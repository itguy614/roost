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
printf '%s\n' "$label" > "$scratch/.m6-spike-owner"
printf '%s\n' "$label" > "$state_root/.m6-spike-owner"
chmod 600 "$scratch/.m6-spike-owner" "$state_root/.m6-spike-owner"
plist_name="$label.plist"
plist="$test_app/Contents/Library/LaunchAgents/$plist_name"
state="$state_root/State With Spaces"
controller="$test_app/Contents/MacOS/roost-desktop"
cli="$test_app/Contents/Helpers/roost"
daemon="$test_app/Contents/Helpers/roost-daemon"
host_id="$label.controller"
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

ditto "$source_app" "$test_app"
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $host_id" \
  "$test_app/Contents/Info.plist"
mkdir -p "$(dirname "$plist")"
python3 - "$plist" "$label" "$state" "$scratch" <<'PY'
import plistlib
import sys
path, label, state, scratch = sys.argv[1:]
plist = {
    "Label": label,
    "BundleProgram": "Contents/Helpers/roost-daemon",
    # launchd passes ProgramArguments[0] as argv[0]; roost-daemon skips it.
    "ProgramArguments": ["Contents/Helpers/roost-daemon", "--state-dir", state],
    "RunAtLoad": True,
    "StandardOutPath": scratch + "/daemon.stdout.log",
    "StandardErrorPath": scratch + "/daemon.stderr.log",
}
with open(path, "wb") as output:
    plistlib.dump(plist, output, fmt=plistlib.FMT_XML, sort_keys=True)
PY

# The cloned GUI executable becomes a small Service Management controller;
# this test proves the bundled daemon executable, not the production GUI.
swiftc -parse-as-library "$repo_root/scripts/spikes/M6ServiceController.swift" \
  -framework AppKit -framework ServiceManagement -o "$controller"
codesign --force --sign - "$controller"
codesign --force --sign - "$test_app"
codesign --verify --strict --deep "$test_app"
signature=$(codesign -dv --verbose=2 "$test_app" 2>&1)
grep -q '^Signature=adhoc$' <<<"$signature"
grep -q '^TeamIdentifier=not set$' <<<"$signature"
[[ "$(lipo -archs "$controller")" == arm64 ]]
[[ "$(lipo -archs "$daemon")" == arm64 ]]

safe_to_remove=0
trap - EXIT INT TERM
exec python3 "$repo_root/scripts/spikes/m6-smappservice-harness.py" actual \
  --controller "$controller" \
  --app "$test_app" \
  --plist-name "$plist_name" \
  --label "$label" \
  --cli "$cli" \
  --state-root "$state_root" \
  --expected-program 'Contents/Helpers/roost-daemon' \
  --artifacts "$scratch" \
  --controller-timeout 6 \
  --start-timeout 6 \
  --verify-timeout 4 \
  --cleanup-timeout 14 \
  --total-timeout 36
