import Darwin
import Foundation
import Testing
@testable import NotificationCore

private final class MockDaemon: @unchecked Sendable {
    let directory: URL
    private var listener: Int32

    init() throws {
        directory = URL(fileURLWithPath: "/private/tmp/roost-client-\(UUID())", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        listener = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        guard listener >= 0 else { throw WireError.transport }
        var address = sockaddr_un()
        let path = Array(directory.appendingPathComponent("roost.sock").path.utf8)
        guard path.count < MemoryLayout.size(ofValue: address.sun_path) else { throw WireError.transport }
        address.sun_len = UInt8(path.count + 3)
        address.sun_family = sa_family_t(AF_UNIX)
        withUnsafeMutableBytes(of: &address.sun_path) { $0.copyBytes(from: path) }
        let addressLength = socklen_t(address.sun_len)
        let result = withUnsafePointer(to: &address) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(listener, $0, addressLength)
            }
        }
        guard result == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        guard chmod(directory.appendingPathComponent("roost.sock").path, 0o600) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        guard Darwin.listen(listener, 4) == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
    }

    deinit {
        if listener >= 0 { close(listener) }
        try? FileManager.default.removeItem(at: directory)
    }

    func closeListener() {
        if listener >= 0 {
            close(listener)
            listener = -1
        }
    }

    func serve(_ handler: @escaping @Sendable (Int32) -> Void) {
        DispatchQueue.global(qos: .utility).async { [listener] in
            let client = Darwin.accept(listener, nil, nil)
            if client >= 0 {
                handler(client)
                close(client)
            }
        }
    }

    func serveConnections(_ count: Int, handler: @escaping @Sendable (Int32) -> Void) -> DispatchGroup {
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global(qos: .utility).async { [listener] in
            let start = Self.threadCPUSeconds()
            defer { group.leave() }
            for _ in 0..<count {
                let client = Darwin.accept(listener, nil, nil)
                guard client >= 0 else { return }
                handler(client)
                close(client)
            }
            MockDaemon.serverCPU.add(Self.threadCPUSeconds() - start)
        }
        return group
    }

    private static let serverCPU = ServerCPU()
    static var serverCPUSeconds: Double { serverCPU.value }
    private static func threadCPUSeconds() -> Double {
        var time = timespec()
        clock_gettime(CLOCK_THREAD_CPUTIME_ID, &time)
        return Double(time.tv_sec) + Double(time.tv_nsec) / 1_000_000_000
    }

    static func request(_ fd: Int32) -> [String: Any]? {
        var bytes = [UInt8](repeating: 0, count: 4096)
        var data = Data()
        while data.count < bytes.count {
            let amount = recv(fd, &bytes, bytes.count, 0)
            guard amount > 0 else { return nil }
            if let end = bytes[..<amount].firstIndex(of: 10) {
                data.append(contentsOf: bytes[..<end])
                return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
            }
            data.append(contentsOf: bytes[..<amount])
        }
        return nil
    }

    static func respond(_ fd: Int32, id: Int, result: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": id, "result": result]) else { return }
        var frame = data
        frame.append(10)
        frame.withUnsafeBytes { bytes in
            guard let base = bytes.baseAddress else { return }
            _ = send(fd, base, bytes.count, 0)
        }
    }

    private final class ServerCPU: @unchecked Sendable {
        private let lock = NSLock()
        private var storage = 0.0
        func add(_ value: Double) { lock.lock(); storage += value; lock.unlock() }
        var value: Double { lock.lock(); defer { lock.unlock() }; return storage }
    }
}

private extension DispatchGroup {
    func waitAsync() async {
        await withCheckedContinuation { continuation in
            notify(queue: .global(qos: .utility)) { continuation.resume() }
        }
    }
}

struct RoostClientTests {
    private final class Counts: @unchecked Sendable {
        private let lock = NSLock()
        private var helloStorage = 0
        private var getStorage = 0
        private var policyStorage = 0
        func hello() { lock.lock(); helloStorage += 1; lock.unlock() }
        func get() { lock.lock(); getStorage += 1; lock.unlock() }
        func policy() { lock.lock(); policyStorage += 1; lock.unlock() }
        var value: (hello: Int, get: Int, policy: Int) {
            lock.lock(); defer { lock.unlock() }; return (helloStorage, getStorage, policyStorage)
        }
    }

    private final class Latencies: @unchecked Sendable {
        private let lock = NSLock()
        private var storage = [Double]()
        func append(_ milliseconds: Double) { lock.lock(); storage.append(milliseconds); lock.unlock() }
        var p95: Double {
            lock.lock(); defer { lock.unlock() }
            let sorted = storage.sorted()
            return sorted.isEmpty ? 0 : sorted[Int(ceil(Double(sorted.count) * 0.95)) - 1]
        }
    }

    private func cpuSeconds() -> Double {
        var usage = rusage()
        getrusage(RUSAGE_SELF, &usage)
        return Double(usage.ru_utime.tv_sec) + Double(usage.ru_utime.tv_usec) / 1_000_000 +
            Double(usage.ru_stime.tv_sec) + Double(usage.ru_stime.tv_usec) / 1_000_000
    }

    @Test func missingSocketFallsBackWithoutBlocking() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("roost-client-offline-\(UUID())")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                attributes: [.posixPermissions: 0o700])
        defer { try? FileManager.default.removeItem(at: directory) }
        let state = try StateFiles(path: directory.path)
        let start = DispatchTime.now().uptimeNanoseconds
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        #expect(value == nil)
        #expect(elapsed < 500_000_000)
    }

    @Test func refusedUnixConnectionFallsBackWithoutBlocking() async throws {
        let daemon = try MockDaemon()
        daemon.closeListener() // Keep the socket inode but make connect fail with ECONNREFUSED.
        let state = try StateFiles(path: daemon.directory.path)
        let start = DispatchTime.now().uptimeNanoseconds
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        #expect(value == nil)
        #expect(elapsed < 500_000_000)
    }

    @Test func slowHelloUsesTheSharedDeadlineAndDoesNotReadAnEvent() async throws {
        let daemon = try MockDaemon()
        daemon.serve { fd in
            guard MockDaemon.request(fd) != nil else { return }
            usleep(600_000) // The client's total budget is 500 ms.
        }
        let state = try StateFiles(path: daemon.directory.path)
        let start = DispatchTime.now().uptimeNanoseconds
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        #expect(value == nil)
        #expect(elapsed < 700_000_000)
    }

    @Test func helloAndEventReadShareOneMonotonicHalfSecondDeadline() async throws {
        let daemon = try MockDaemon()
        daemon.serve { fd in
            guard let hello = MockDaemon.request(fd),
                  let helloId = hello["id"] as? Int else { return }
            usleep(300_000)
            MockDaemon.respond(fd, id: helloId, result: [
                "protocol_version": 1,
                "capabilities": ["event.history", "notifications.event.policy", "event.get"],
            ])
            guard let lookup = MockDaemon.request(fd), let lookupId = lookup["id"] as? Int else { return }
            usleep(300_000)
            MockDaemon.respond(fd, id: lookupId, result: [
                "event": ["process_kind": "worker"],
                "display": ["project_name": "Admin", "profile_name": "Default"],
            ])
        }
        let state = try StateFiles(path: daemon.directory.path)
        let start = DispatchTime.now().uptimeNanoseconds
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        let elapsed = DispatchTime.now().uptimeNanoseconds - start
        #expect(value == nil)
        #expect(elapsed < 700_000_000, "the 300 ms hello delay and read delay must share one 500 ms allowance")
    }

    @Test func failedHelloFallsBackWithoutIssuingEventLookup() async throws {
        let daemon = try MockDaemon()
        daemon.serve { fd in
            guard let hello = MockDaemon.request(fd), let id = hello["id"] as? Int else { return }
            MockDaemon.respond(fd, id: id, result: ["protocol_version": 1, "capabilities": ["event.history"]])
        }
        let state = try StateFiles(path: daemon.directory.path)
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        #expect(value == nil)
    }

    @Test func connectionClosedAfterHelloFallsBackWhenEventReadCannotComplete() async throws {
        let daemon = try MockDaemon()
        daemon.serve { fd in
            guard let hello = MockDaemon.request(fd), let id = hello["id"] as? Int else { return }
            MockDaemon.respond(fd, id: id, result: [
                "protocol_version": 1,
                "capabilities": ["event.history", "notifications.event.policy", "event.get"],
            ])
            // Closing the peer before a response exercises the optional read failure path.
        }
        let state = try StateFiles(path: daemon.directory.path)
        let value = await RoostClient(state: state).eventDisplay(id: UUID(), lineage: String(repeating: "a", count: 32))
        #expect(value == nil)
    }

    @Test @MainActor func matchedQuietAndEligibleEnrichmentBurstCountsAndCpu() async throws {
        let burst = 32
        let baselineDaemon = try MockDaemon()
        let baselineCounts = Counts()
        let baselineServer = baselineDaemon.serveConnections(burst) { fd in
            guard let hello = MockDaemon.request(fd), let helloId = hello["id"] as? Int else { return }
            baselineCounts.hello()
            MockDaemon.respond(fd, id: helloId, result: [
                "protocol_version": 1,
                "capabilities": ["event.history", "notifications.event.policy"],
            ])
            guard let operation = MockDaemon.request(fd), let operationId = operation["id"] as? Int,
                  operation["method"] as? String == "notifications.event.policy" else { return }
            baselineCounts.policy()
            MockDaemon.respond(fd, id: operationId, result: ["policy": "eligible"])
        }
        let baselineState = try StateFiles(path: baselineDaemon.directory.path)
        let baselineSink = BurstSink()
        let events = (0..<burst).map { _ in Event(id: UUID(), kind: "process_crash", at: 9_999) }
        let serverBeforeBaseline = MockDaemon.serverCPUSeconds
        let baselineStart = cpuSeconds()
        let baseline = Delivery(journal: Journal(), persist: { _ in }, sink: baselineSink, now: { 10_000 })
        for (index, event) in events.enumerated() {
            _ = try await baseline.process(Page(lineage: String(repeating: "a", count: 32), items: [event],
                next_cursor: "base-\(index)", has_more: false)) { id, lineage in
                    try await RoostClient(state: baselineState).policy(id: id, lineage: lineage)
                }
        }
        await baselineServer.waitAsync()
        let baselineTotalCPU = cpuSeconds() - baselineStart
        let baselineFixtureCPU = MockDaemon.serverCPUSeconds - serverBeforeBaseline
        let baselineHelperCPU = max(0, baselineTotalCPU - baselineFixtureCPU)

        let daemon = try MockDaemon()
        let counts = Counts()
        let eventGetLatency = Latencies()
        let candidateServer = daemon.serveConnections(burst * 3) { fd in
            guard let hello = MockDaemon.request(fd), let helloId = hello["id"] as? Int else { return }
            counts.hello()
            MockDaemon.respond(fd, id: helloId, result: [
                "protocol_version": 1,
                "capabilities": ["event.history", "notifications.event.policy", "event.get"],
            ])
            guard let operation = MockDaemon.request(fd), let operationId = operation["id"] as? Int,
                  let method = operation["method"] as? String else { return }
            switch method {
            case "notifications.event.policy":
                counts.policy()
                MockDaemon.respond(fd, id: operationId, result: ["policy": "eligible"])
            case "event.get":
                counts.get()
                MockDaemon.respond(fd, id: operationId, result: [
                    "event": ["process_kind": "worker"],
                    "display": ["project_name": "Admin", "profile_name": "Default"],
                ])
            default: return
            }
        }
        let state = try StateFiles(path: daemon.directory.path)
        let sink = BurstSink()
        let policyLatency = Latencies()
        let serverBeforeCandidate = MockDaemon.serverCPUSeconds
        let enrichedStart = cpuSeconds()
        let enriched = Delivery(journal: Journal(), persist: { _ in }, sink: sink, now: { 10_000 }, display: { id, lineage in
            let client = RoostClient(state: state)
            let start = DispatchTime.now().uptimeNanoseconds
            let result = await client.eventDisplay(id: id, lineage: lineage)
            eventGetLatency.append(Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
            return result
        })
        for (index, event) in events.enumerated() {
            _ = try await enriched.process(Page(lineage: String(repeating: "a", count: 32), items: [event],
                next_cursor: "live-\(index)", has_more: false)) { id, lineage in
                    let start = DispatchTime.now().uptimeNanoseconds
                    let result = try await RoostClient(state: state).policy(id: id, lineage: lineage)
                    policyLatency.append(Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000)
                    return result
                }
        }
        await candidateServer.waitAsync()
        let totalCandidateCPU = cpuSeconds() - enrichedStart
        let fixtureServerCPU = MockDaemon.serverCPUSeconds - serverBeforeCandidate
        let enrichedCPU = max(0, totalCandidateCPU - fixtureServerCPU)
        #expect(baselineSink.submissions == burst)
        #expect(sink.submissions == burst)
        #expect(baselineCounts.value.hello == burst)
        #expect(baselineCounts.value.policy == burst)
        #expect(counts.value.hello == burst * 3)
        #expect(counts.value.get == burst)
        #expect(counts.value.policy == burst * 2)
        print("HELPER_ENRICHMENT_SCREEN burst=\(burst) baseline_helper_cpu_est_s=\(baselineHelperCPU) baseline_fixture_server_thread_cpu_s=\(baselineFixtureCPU) baseline_hello=\(baselineCounts.value.hello) baseline_policy=\(baselineCounts.value.policy) candidate_helper_cpu_est_s=\(enrichedCPU) candidate_fixture_server_thread_cpu_s=\(fixtureServerCPU) candidate_total_client_fixture_cpu_s=\(totalCandidateCPU) candidate_hello=\(counts.value.hello) candidate_policy=\(counts.value.policy) candidate_event_get=\(counts.value.get) candidate_event_display_p95_ms=\(eventGetLatency.p95) candidate_policy_ipc_p95_ms=\(policyLatency.p95) submissions=\(sink.submissions) sequential_outstanding_peak=1")
    }
}

@MainActor private final class BurstSink: NotificationSink {
    private(set) var submissions = 0
    func permission() async -> Permission { .authorized }
    func submit(identifier: String, kind: String, route: String, display: NotificationDisplay?) async -> SinkResult {
        submissions += 1
        return .accepted
    }
}
