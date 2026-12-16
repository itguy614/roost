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
}

struct RoostClientTests {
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
}
