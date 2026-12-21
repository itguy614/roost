#!/bin/bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/roost m6 sm compare.XXXXXX")
app="$scratch/SM Comparison Probe.app"
plist_name="dev.roost.m6.compare.$(uuidgen | tr '[:upper:]' '[:lower:]').plist"
label=${plist_name%.plist}
plist="$app/Contents/Library/LaunchAgents/$plist_name"
marker="$scratch/probe marker.txt"
controller="$app/Contents/MacOS/Controller"
probe="$app/Contents/Helpers/m6-probe-agent"
host_id="$label.controller"
state_root=$(mktemp -d /tmp/roostm6compare.XXXXXX)
printf '%s\n' "$label" > "$scratch/.m6-spike-owner"
printf '%s\n' "$label" > "$state_root/.m6-spike-owner"
chmod 600 "$scratch/.m6-spike-owner" "$state_root/.m6-spike-owner"
safe_to_remove=1
cleanup_setup() {
  if [[ "$safe_to_remove" == 1 ]]; then
    python3 - "$scratch" "$state_root" <<'PY'
import shutil
import sys
for path in sys.argv[1:]:
    shutil.rmtree(path, ignore_errors=True)
PY
    safe_to_remove=0
  fi
}
trap cleanup_setup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$app/Contents/MacOS" "$app/Contents/Helpers" \
  "$app/Contents/Library/LaunchAgents"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>$host_id</string><key>CFBundleExecutable</key><string>Controller</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleName</key><string>M6 SM Comparison Probe</string><key>CFBundleVersion</key><string>1</string><key>LSUIElement</key><true/><key>NSPrincipalClass</key><string>NSApplication</string></dict></plist>
PLIST

cat > "$scratch/ProbeAgent.swift" <<'SWIFT'
import Foundation
let marker = URL(fileURLWithPath: CommandLine.arguments.last!)
try Data("\(ProcessInfo.processInfo.processIdentifier)\n".utf8).write(to: marker, options: .atomic)
while true { usleep(100_000) }
SWIFT

swiftc "$scratch/ProbeAgent.swift" -o "$probe"
swiftc -parse-as-library "$repo_root/scripts/spikes/M6ServiceController.swift" \
  -framework AppKit -framework ServiceManagement -o "$controller"
codesign --force --sign - "$probe"
codesign --force --sign - "$controller"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"
[[ "$(lipo -archs "$probe")" == arm64 && "$(lipo -archs "$controller")" == arm64 ]]

safe_to_remove=0
trap - EXIT INT TERM
exec python3 "$repo_root/scripts/spikes/m6-smappservice-harness.py" compare \
  --controller "$controller" \
  --app "$app" \
  --plist-name "$plist_name" \
  --plist-path "$plist" \
  --label "$label" \
  --probe-binary "$probe" \
  --marker "$marker" \
  --absolute-program "$probe" \
  --bundle-program 'Contents/Helpers/m6-probe-agent' \
  --artifacts "$scratch" \
  --state-root "$state_root" \
  --controller-timeout 6 \
  --start-timeout 6 \
  --verify-timeout 4 \
  --cleanup-timeout 14 \
  --total-timeout 60
