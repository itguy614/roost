#!/bin/bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/roost m6 sm compare.XXXXXX")
app="$scratch/SM Comparison Probe.app"
label="dev.roost.m6.compare.$(uuidgen | tr '[:upper:]' '[:lower:]')"
plist_name="$label.plist"
plist="$app/Contents/Library/LaunchAgents/$plist_name"
marker="$scratch/probe marker.txt"
result="$scratch/result.txt"
controller_pid=

cleanup() {
  if [[ -n "${controller_pid:-}" ]]; then
    kill -TERM "$controller_pid" >/dev/null 2>&1 || true
    wait "$controller_pid" >/dev/null 2>&1 || true
  fi
  python3 - "$scratch" <<'PY'
import shutil
import sys
shutil.rmtree(sys.argv[1])
PY
}
trap cleanup EXIT INT TERM

mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers" \
  "$app/Contents/Library/LaunchAgents"
cat > "$scratch/ProbeAgent.swift" <<'SWIFT'
import Foundation
let marker = URL(fileURLWithPath: CommandLine.arguments.last!)
try Data("\(ProcessInfo.processInfo.processIdentifier)\n".utf8).write(to: marker, options: .atomic)
while true { usleep(100_000) }
SWIFT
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
        guard args.count == 5 else { finish(64, "usage: Controller register|cleanup PLIST LABEL RESULT"); return }
        let mode = args[1]
        let plist = args[2]
        let label = args[3]
        let result = URL(fileURLWithPath: args[4])
        let service = SMAppService.agent(plistName: plist)
        var lines = ["bundle=\(Bundle.main.bundleURL.path)", "initial_status=\(service.status)"]

        do {
            if mode == "register" {
                try service.register()
                lines.append("register=returned")
                for _ in 0..<60 {
                    if FileManager.default.fileExists(atPath: result.deletingLastPathComponent().appendingPathComponent("probe marker.txt").path) { break }
                    usleep(100_000)
                }
            } else if mode == "cleanup" {
                if service.status == .enabled {
                    try service.unregister()
                    lines.append("cleanup=unregistered-enabled-test-label")
                } else {
                    lines.append("cleanup=skipped-status-\(service.status)")
                }
            } else {
                finish(64, "unknown mode")
                return
            }
        } catch {
            lines.append("api_error=\(type(of: error))")
        }

        lines.append("status_after=\(service.status)")
        lines.append(contentsOf: launchctlSummary(label: label))

        // Only unregister this disposable test label when Service Management
        // reports it enabled. Never bootstrap around unknown/denied consent.
        if service.status == .enabled {
            do {
                try service.unregister()
                lines.append("cleanup=unregistered-enabled-test-label")
            } catch {
                lines.append("cleanup_error=\(type(of: error))")
            }
        } else {
            lines.append("cleanup=skipped-status-\(service.status)")
        }
        for _ in 0..<50 {
            if launchctlSummary(label: label).contains("job=absent") { break }
            usleep(100_000)
        }
        lines.append(contentsOf: launchctlSummary(label: label))
        finish(0, lines.joined(separator: "\n"))
    }

    private func launchctlSummary(label: String) -> [String] {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/bin/launchctl")
        process.arguments = ["print", "gui/\(getuid())/\(label)"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        do {
            try process.run()
            process.waitUntilExit()
            let text = String(data: pipe.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            if process.terminationStatus != 0 { return ["job=absent"] }
            return text.split(separator: "\n").compactMap { raw in
                let line = raw.trimmingCharacters(in: .whitespaces)
                if line.hasPrefix("state =") || line.hasPrefix("program identifier =") ||
                   line.hasPrefix("runs =") || line.hasPrefix("last exit") || line.hasPrefix("job state =") {
                    return "launchd_" + line
                }
                return nil
            }
        } catch {
            return ["launchctl_error=\(type(of: error))"]
        }
    }

    private func finish(_ code: Int32, _ text: String) {
        guard CommandLine.arguments.count >= 5 else { exit(code) }
        let output = URL(fileURLWithPath: CommandLine.arguments[4])
        try? Data((text + "\n").utf8).write(to: output, options: .atomic)
        NSApp.terminate(nil)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { exit(code) }
    }
}
SWIFT

swiftc "$scratch/ProbeAgent.swift" -o "$app/Contents/Helpers/m6-probe-agent"
swiftc -parse-as-library "$scratch/Controller.swift" -framework AppKit \
  -framework ServiceManagement -o "$app/Contents/MacOS/Controller"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>dev.roost.m6.compare.controller</string><key>CFBundleExecutable</key><string>Controller</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleName</key><string>M6 SM Comparison Probe</string><key>CFBundleVersion</key><string>1</string><key>LSUIElement</key><true/><key>NSPrincipalClass</key><string>NSApplication</string></dict></plist>
PLIST

write_plist() {
  python3 - "$plist" "$label" "$1" "$app/Contents/Helpers/m6-probe-agent" "$marker" <<'PY'
import plistlib
import sys
destination, label, mode, program, marker = sys.argv[1:]
data = {
    "Label": label,
    "ProgramArguments": ["m6-probe-agent", marker],
    "RunAtLoad": True,
}
if mode == "Program":
    data["Program"] = program
else:
    data["BundleProgram"] = "Contents/Helpers/m6-probe-agent"
with open(destination, "wb") as output:
    plistlib.dump(data, output, fmt=plistlib.FMT_XML, sort_keys=True)
PY
}

run_controller() {
  local trial=$1
  local attempt
  rm -f -- "$marker" "$result"
  "$app/Contents/MacOS/Controller" register "$plist_name" "$label" "$result" &
  controller_pid=$!
  for attempt in $(seq 1 100); do
    [[ -f "$result" ]] && break
    sleep 0.1
  done
  if [[ ! -f "$result" ]]; then
    "$app/Contents/MacOS/Controller" cleanup "$plist_name" "$label" "$result" >/dev/null 2>&1 || true
    printf '%s: controller exceeded 10-second bound\n' "$trial" >&2
    return 1
  fi
  wait "$controller_pid" || true
  controller_pid=
  printf '\n=== %s ===\n' "$trial"
  cat "$result"
  if launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1; then
    printf '%s: disposable launchd job remains after cleanup\n' "$trial" >&2
    return 1
  fi
}

codesign --force --sign - "$app/Contents/Helpers/m6-probe-agent"
codesign --force --sign - "$app/Contents/MacOS/Controller"
write_plist Program
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
run_controller "SMAppService absolute Program"

write_plist BundleProgram
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
run_controller "SMAppService bundle-relative BundleProgram"

printf '\nBoth variants used one app bundle ID, executable bytes, ad-hoc signature mode, label, argv, host and Service Management API. Only the plist executable key/value and resulting bundle seal differed.\n'
