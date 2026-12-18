#!/bin/bash
set -euo pipefail

if [[ $# != 1 || "$1" != *.app ]]; then
  printf 'Usage: %s /temporary/path/Roost-Disposable.app\n' "$0" >&2
  exit 2
fi

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
source_app=$(cd "$(dirname "$1")" && pwd -P)/$(basename "$1")
case "$source_app" in
  "${TMPDIR:-/tmp}"/*|/var/folders/*/T/*|/private/var/folders/*/T/*) ;;
  *) printf 'Refusing non-temporary source app path: %s\n' "$source_app" >&2; exit 2 ;;
esac
[[ -d "$source_app" && "$source_app" != "$HOME/Applications/Roost.app" ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$source_app/Contents/Info.plist")" == dev.roost.desktop ]]
codesign --verify --strict --deep "$source_app"

scratch=$(mktemp -d "${TMPDIR:-/tmp}/roost m6 real daemon sm.XXXXXX")
state_root=$(mktemp -d /tmp/roostm6.XXXXXX)
test_app="$scratch/Roost Disposable Service Test.app"
label="dev.roost.m6.realdaemon.$(uuidgen | tr '[:upper:]' '[:lower:]')"
plist_name="$label.plist"
plist="$test_app/Contents/Library/LaunchAgents/$plist_name"
state="$state_root/State With Spaces"
result="$scratch/result.json"
controller_pid=
registered=0
keep=${KEEP_M6_SPIKE:-0}

cleanup() {
  if [[ -n "${controller_pid:-}" ]]; then
    kill -TERM "$controller_pid" >/dev/null 2>&1 || true
    wait "$controller_pid" >/dev/null 2>&1 || true
  fi
  if [[ "$registered" == 1 ]] && launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1; then
    # This is only a temporary test label whose explicit registration this
    # script initiated. bootout stops it; it cannot start or bypass approval.
    launchctl bootout "gui/$(id -u)/$label" >/dev/null 2>&1 || true
  fi
  if [[ "$keep" == 1 ]]; then
    printf 'Disposable service test artifacts retained: %s %s\n' "$scratch" "$state_root"
  else
    python3 - "$scratch" "$state_root" <<'PY'
import shutil
import sys
for path in sys.argv[1:]:
    shutil.rmtree(path)
PY
  fi
}
trap cleanup EXIT INT TERM

mkdir -p "$test_app"
ditto "$source_app/Contents" "$test_app/Contents"
mkdir -p "$test_app/Contents/Library/LaunchAgents"
# Use a unique disposable host identity so Service Management cannot confuse
# this harness with a running or installed production Roost GUI.
/usr/libexec/PlistBuddy -c 'Set :CFBundleIdentifier dev.roost.m6.actualdaemon.controller' \
  "$test_app/Contents/Info.plist"

cat > "$scratch/Controller.swift" <<'SWIFT'
import AppKit
import Foundation
import ServiceManagement

@main
final class Controller: NSObject, NSApplicationDelegate {
    static func main() {
        let app = NSApplication.shared
        let delegate = Controller()
        app.setActivationPolicy(.accessory)
        app.delegate = delegate
        app.run()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let args = CommandLine.arguments
        guard args.count == 7 else { finish(64, ["error": "usage"]); return }
        let plist = args[1]
        let label = args[2]
        let state = args[3]
        let cli = args[4]
        let result = URL(fileURLWithPath: args[5])
        let service = SMAppService.agent(plistName: plist)
        var report: [String: Any] = [
            "bundle": Bundle.main.bundleURL.path,
            "initialServiceStatus": String(describing: service.status),
            "stage": "entered-controller",
        ]
        writeReport(report, to: result)

        report["stage"] = "register-call"
        writeReport(report, to: result)
        do {
            try service.register()
            report["registerReturned"] = true
        } catch {
            report["registerErrorType"] = String(describing: type(of: error))
        }
        report["serviceStatusAfterRegister"] = String(describing: service.status)
        report["stage"] = "register-returned"
        writeReport(report, to: result)

        guard service.status == .enabled else {
            report["daemonStatus"] = "not-probed-service-not-enabled"
            // Do not bootstrap or unregister around required/ambiguous approval.
            finish(0, report)
            return
        }

        var liveStatus: String?
        report["stage"] = "waiting-for-daemon-ipc"
        writeReport(report, to: result)
        for _ in 0..<100 {
            if let output = cliStatus(cli: cli, state: state) {
                liveStatus = output
                break
            }
            usleep(100_000)
        }
        report["daemonStatus"] = liveStatus ?? "unavailable-before-deadline"
        report["stage"] = "daemon-ipc-observed"
        writeReport(report, to: result)
        report["launchdBeforeUnregister"] = launchctlSummary(label: label)

        do {
            try service.unregister()
            report["unregisterReturned"] = true
        } catch {
            report["unregisterErrorType"] = String(describing: type(of: error))
        }

        var jobAbsent = false
        var ipcUnavailable = false
        for _ in 0..<100 {
            jobAbsent = launchctlSummary(label: label) == nil
            ipcUnavailable = cliStatus(cli: cli, state: state) == nil
            if jobAbsent && ipcUnavailable { break }
            usleep(100_000)
        }
        report["serviceStatusAfterUnregister"] = String(describing: service.status)
        report["jobAbsentAfterUnregister"] = jobAbsent
        report["ipcUnavailableAfterUnregister"] = ipcUnavailable
        report["stateDirectory"] = state
        finish(jobAbsent && ipcUnavailable ? 0 : 2, report)
    }

    private func cliStatus(cli: String, state: String) -> String? {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: cli)
        process.arguments = ["--state-dir", state, "daemon", "status"]
        let output = Pipe()
        let error = Pipe()
        process.standardOutput = output
        process.standardError = error
        do {
            try process.run()
            process.waitUntilExit()
            guard process.terminationStatus == 0 else { return nil }
            return String(data: output.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8)
        } catch { return nil }
    }

    private func writeReport(_ report: [String: Any], to url: URL) {
        if let data = try? JSONSerialization.data(withJSONObject: report, options: [.prettyPrinted, .sortedKeys]) {
            try? data.write(to: url, options: .atomic)
        }
    }

    private func launchctlSummary(label: String) -> String? {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["print", "gui/\(getuid())/\(label)"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        do {
            try process.run()
            process.waitUntilExit()
            guard process.terminationStatus == 0 else { return nil }
            let text = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            return text.split(separator: "\n").compactMap { raw -> String? in
                let line = raw.trimmingCharacters(in: .whitespaces)
                if line.hasPrefix("state =") || line.hasPrefix("program identifier =") ||
                   line.hasPrefix("runs =") || line.hasPrefix("last exit") || line.hasPrefix("job state =") {
                    return line
                }
                return nil
            }.joined(separator: "; ")
        } catch { return "launchctl-error-\(type(of: error))" }
    }

    private func finish(_ code: Int32, _ report: [String: Any]) {
        let url = URL(fileURLWithPath: CommandLine.arguments[5])
        if let data = try? JSONSerialization.data(withJSONObject: report, options: [.prettyPrinted, .sortedKeys]) {
            try? data.write(to: url, options: .atomic)
        }
        NSApp.terminate(nil)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { exit(code) }
    }
}
SWIFT

controller="$test_app/Contents/MacOS/roost-desktop"
swiftc -parse-as-library "$scratch/Controller.swift" -framework AppKit \
  -framework ServiceManagement -o "$controller"
python3 - "$plist" "$label" "$state" "$scratch" <<'PY'
import plistlib
import sys
path, label, state, scratch = sys.argv[1:]
data = {
    "Label": label,
    "BundleProgram": "Contents/Helpers/roost-daemon",
    # launchd passes ProgramArguments[0] as argv[0]; the daemon skips argv[0]
    # before parsing --state-dir.
    "ProgramArguments": ["Contents/Helpers/roost-daemon", "--state-dir", state],
    "RunAtLoad": True,
    "StandardOutPath": scratch + "/daemon.stdout.log",
    "StandardErrorPath": scratch + "/daemon.stderr.log",
}
with open(path, "wb") as output:
    plistlib.dump(data, output, fmt=plistlib.FMT_XML, sort_keys=True)
PY

codesign --force --sign - "$controller"
codesign --force --sign - "$test_app"
codesign --verify --strict --deep "$test_app"
signature=$(codesign -dv --verbose=2 "$test_app" 2>&1)
grep -q '^Signature=adhoc$' <<<"$signature"
grep -q '^TeamIdentifier=not set$' <<<"$signature"
[[ "$(lipo -archs "$controller")" == arm64 ]]
[[ "$(lipo -archs "$test_app/Contents/Helpers/roost-daemon")" == arm64 ]]

"$controller" "$plist_name" "$label" "$state" \
  "$test_app/Contents/Helpers/roost" "$result" ignored \
  > "$scratch/controller.stdout" 2> "$scratch/controller.stderr" &
controller_pid=$!
registered=1
for attempt in $(seq 1 120); do
  [[ -f "$result" ]] && break
  sleep 0.1
done
if [[ ! -f "$result" ]]; then
  printf 'Controller exceeded its 12-second bound; test label: %s\n' "$label" >&2
  cat "$result" >&2 2>/dev/null || true
  cat "$scratch/controller.stdout" "$scratch/controller.stderr" >&2 2>/dev/null || true
  exit 1
fi
wait "$controller_pid"
controller_pid=
cat "$result"
python3 - "$result" <<'PY'
import json
import sys
report = json.load(open(sys.argv[1], encoding="utf-8"))
if report.get("serviceStatusAfterRegister") != "SMAppServiceStatus(rawValue: 1)":
    print("SMAppService did not reach enabled; no launchctl fallback was attempted")
    raise SystemExit(2)
if not report.get("daemonStatus", "").startswith("{"):
    print("Daemon IPC did not become healthy")
    raise SystemExit(3)
if report.get("jobAbsentAfterUnregister") is not True or report.get("ipcUnavailableAfterUnregister") is not True:
    print("Unregister did not fully stop the disposable daemon")
    raise SystemExit(4)
PY
if launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1; then
  printf 'Disposable service remains after unregister: %s\n' "$label" >&2
  exit 1
fi
registered=0
printf 'Ad-hoc SMAppService actual-daemon probe passed. No KeepAlive was configured.\n'
