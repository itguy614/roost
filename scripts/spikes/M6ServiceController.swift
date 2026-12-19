import AppKit
import Darwin
import Foundation
import ServiceManagement

@main
final class M6ServiceController: NSObject, NSApplicationDelegate {
    static func main() {
        let app = NSApplication.shared
        let delegate = M6ServiceController()
        app.setActivationPolicy(.accessory)
        app.delegate = delegate
        app.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let args = CommandLine.arguments
        guard args.count == 4 else {
            finish(64, ["error": "usage", "operation": "invalid"])
            return
        }

        let operation = args[1]
        let plistName = args[2]
        let label = args[3]
        let service = SMAppService.agent(plistName: plistName)
        let initialStatus = statusName(service.status)
        var result: [String: Any] = [
            "operation": operation,
            "label": label,
            "initialStatus": initialStatus,
        ]
        var exitCode: Int32 = 0

        switch operation {
        case "register":
            do {
                try service.register()
                result["registerReturned"] = true
            } catch {
                result["registerReturned"] = false
                result["errorType"] = String(describing: type(of: error))
                exitCode = 2
            }
            let finalStatus = statusName(service.status)
            result["status"] = finalStatus
            if finalStatus != "enabled" { exitCode = 2 }

        case "unregister":
            switch service.status {
            case .enabled, .requiresApproval:
                do {
                    try service.unregister()
                    result["unregisterReturned"] = true
                } catch {
                    result["unregisterReturned"] = false
                    result["errorType"] = String(describing: type(of: error))
                    exitCode = 2
                }
            case .notRegistered, .notFound:
                result["unregisterReturned"] = true
            @unknown default:
                result["unregisterReturned"] = false
                result["errorType"] = "UnknownServiceStatus"
                exitCode = 2
            }
            let finalStatus = statusName(service.status)
            result["status"] = finalStatus
            if finalStatus != "notRegistered" && finalStatus != "notFound" { exitCode = 2 }

        case "status":
            result["status"] = statusName(service.status)

        default:
            result["errorType"] = "UnknownOperation"
            exitCode = 64
        }

        finish(exitCode, result)
    }

    private func statusName(_ status: SMAppService.Status) -> String {
        switch status {
        case .notRegistered: return "notRegistered"
        case .enabled: return "enabled"
        case .requiresApproval: return "requiresApproval"
        case .notFound: return "notFound"
        @unknown default: return "unknown"
        }
    }

    private func finish(_ code: Int32, _ result: [String: Any]) {
        if let data = try? JSONSerialization.data(withJSONObject: result, options: [.sortedKeys]) {
            FileHandle.standardOutput.write(data)
            FileHandle.standardOutput.write(Data("\n".utf8))
        }
        fflush(stdout)
        Darwin.exit(code)
    }
}
