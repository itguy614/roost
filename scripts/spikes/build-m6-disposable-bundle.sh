#!/bin/bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/roost m6 package spike.XXXXXX")
metachar_dir="$scratch/literal \$cash \`tick\` \"double\" \\backslash 'single quote'"
bundle="$metachar_dir/Roost Disposable Test.app"
helper="$bundle/Contents/Library/LoginItems/Roost Notifications.app"
keep=${KEEP_M6_SPIKE:-0}

cleanup() {
  if [[ "$keep" == 1 ]]; then
    printf 'Disposable package retained at: %s\n' "$scratch"
  else
    rm -rf -- "$scratch"
  fi
}
trap cleanup EXIT

# Tauri may infer a signing identity from certificate-related environment
# variables. Remove all known signing/notarization inputs and explicitly set
# both configuration and environment to ad-hoc signing. The post-build check
# below fails closed unless the resulting GUI signature is ad-hoc.
(cd "$repo_root/apps/desktop" && env \
  -u APPLE_CERTIFICATE -u APPLE_CERTIFICATE_PASSWORD -u APPLE_CERTIFICATE_PATH \
  -u APPLE_ID -u APPLE_PASSWORD -u APPLE_TEAM_ID \
  -u APPLE_API_ISSUER -u APPLE_API_KEY -u APPLE_API_KEY_PATH \
  -u APPLE_APPLICATION_SPECIFIC_PASSWORD -u APPLE_PROVIDER_SHORT_NAME \
  -u TAURI_SIGNING_PRIVATE_KEY -u TAURI_SIGNING_PRIVATE_KEY_PATH \
  -u TAURI_SIGNING_PRIVATE_KEY_PASSWORD \
  APPLE_SIGNING_IDENTITY=- \
  npm run tauri -- build --bundles app \
  --config '{"bundle":{"active":true,"macOS":{"signingIdentity":"-"}}}')
(cd "$repo_root" && cargo build --release -p roost-cli -p roost-daemon)
swift build --package-path "$repo_root/apps/notification-helper" \
  --scratch-path "$scratch/swift" -c release
helper_bin=$(swift build --package-path "$repo_root/apps/notification-helper" \
  --scratch-path "$scratch/swift" -c release --show-bin-path)/RoostNotificationHelper

source_app="$repo_root/apps/desktop/src-tauri/target/release/bundle/macos/Roost.app"
[[ -d "$source_app" && -x "$repo_root/target/release/roost" && \
   -x "$repo_root/target/release/roost-daemon" && -x "$helper_bin" ]]
source_gui="$source_app/Contents/MacOS/roost-desktop"
gui_archs=$(lipo -archs "$source_gui")
[[ "$gui_archs" == arm64 ]]
source_signature=$(codesign -dv --verbose=2 "$source_app" 2>&1)
grep -q '^Signature=adhoc$' <<<"$source_signature"
grep -q '^TeamIdentifier=not set$' <<<"$source_signature"

mkdir -p "$metachar_dir"
mkdir -p "$bundle" "$bundle/Contents/Helpers" "$bundle/Contents/Library/LoginItems" \
  "$helper/Contents/MacOS"
ditto "$source_app/Contents" "$bundle/Contents"
install -m 755 "$repo_root/target/release/roost" "$bundle/Contents/Helpers/roost"
install -m 755 "$repo_root/target/release/roost-daemon" "$bundle/Contents/Helpers/roost-daemon"
install -m 755 "$helper_bin" "$helper/Contents/MacOS/RoostNotificationHelper"
cat > "$helper/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.roost.notifications</string>
<key>CFBundleExecutable</key><string>RoostNotificationHelper</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleName</key><string>Roost Notifications</string>
<key>CFBundleDisplayName</key><string>Roost Notifications</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST

# Sign nested code first, then the containing app. This is an ad-hoc layout
# check only; it is not signing or distribution acceptance evidence.
codesign --force --sign - "$bundle/Contents/Helpers/roost"
codesign --force --sign - "$bundle/Contents/Helpers/roost-daemon"
codesign --force --sign - "$helper/Contents/MacOS/RoostNotificationHelper"
codesign --force --sign - "$helper"
codesign --force --sign - "$bundle"
codesign --verify --strict --deep --verbose=2 "$bundle"

[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$bundle/Contents/Info.plist")" == dev.roost.desktop ]]
[[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$helper/Contents/Info.plist")" == dev.roost.notifications ]]
bundle_signature=$(codesign -dv --verbose=2 "$bundle" 2>&1)
helper_signature=$(codesign -dv --verbose=2 "$helper" 2>&1)
helper_binary_signature=$(codesign -dv --verbose=2 "$helper/Contents/MacOS/RoostNotificationHelper" 2>&1)
grep -q '^Identifier=dev.roost.desktop$' <<<"$bundle_signature"
grep -q '^Identifier=dev.roost.notifications$' <<<"$helper_signature"
grep -q '^Identifier=dev.roost.notifications$' <<<"$helper_binary_signature"
[[ "$(lipo -archs "$bundle/Contents/Helpers/roost")" == arm64 ]]
[[ "$(lipo -archs "$bundle/Contents/Helpers/roost-daemon")" == arm64 ]]
[[ "$(lipo -archs "$helper/Contents/MacOS/RoostNotificationHelper")" == arm64 ]]

# Exercise only side-effect-free usage paths; never contact or launch the real daemon.
"$bundle/Contents/Helpers/roost" --help > "$scratch/cli-help.txt"
"$bundle/Contents/Helpers/roost-daemon" --help > "$scratch/daemon-help.txt"
grep -q '^Usage:' "$scratch/cli-help.txt"
grep -q '^Usage:' "$scratch/daemon-help.txt"

# Generate a POSIX single-quoted executable path with Python's shlex.quote.
# One writer is used for both initial and repaired shims; no eval is involved.
write_cli_shim() {
  python3 - "$1" "$2" <<'PY'
import os
import shlex
import sys

target, shim = sys.argv[1:]
with open(shim, "w", encoding="utf-8") as output:
    output.write("#!/bin/sh\nexec " + shlex.quote(target) + ' "$@"\n')
os.chmod(shim, 0o700)
PY
}

# Both paths contain spaces and literal $, backtick, double quote, backslash,
# and apostrophe characters. The wrapper is a disposable test file only.
shim="$metachar_dir/Roost CLI Shim With Spaces"
write_cli_shim "$bundle/Contents/Helpers/roost" "$shim"
"$shim" --help > "$scratch/shim-help.txt"
cmp "$scratch/cli-help.txt" "$scratch/shim-help.txt"

# Moving a signed app bundle preserves its signature. An old absolute shim is
# expected to fail until repair rewrites its validated fixed-location target.
relocated="$metachar_dir/Roost Relocated With Spaces.app"
mv "$bundle" "$relocated"
codesign --verify --strict --deep "$relocated"
if "$shim" --help >/dev/null 2>&1; then
  printf 'Old fixed-path shim unexpectedly survived bundle relocation\n' >&2
  exit 1
fi
write_cli_shim "$relocated/Contents/Helpers/roost" "$shim"
"$shim" --help > "$scratch/relocated-help.txt"
cmp "$scratch/cli-help.txt" "$scratch/relocated-help.txt"

if find "$relocated" \( -name '*.sqlite*' -o -name 'roost.sock' -o -name 'helper-journal*' \) -print | grep -q .; then
  printf 'Unexpected mutable state found inside app bundle\n' >&2
  exit 1
fi

printf 'Disposable package layout and CLI path checks passed.\n'
printf 'GUI: %s/Contents/MacOS/roost-desktop\n' "$relocated"
printf 'CLI: %s/Contents/Helpers/roost\n' "$relocated"
printf 'Daemon: %s/Contents/Helpers/roost-daemon\n' "$relocated"
printf 'Notification helper: %s/Contents/Library/LoginItems/Roost Notifications.app/Contents/MacOS/RoostNotificationHelper\n' "$relocated"
printf 'Daemon default state: $HOME/Library/Application Support/Roost (resolved at runtime; outside bundle)\n'
printf 'GUI architecture: %s\n' "$gui_archs"
printf 'Outer signing mode: ad-hoc (identity configured as "-")\n'
