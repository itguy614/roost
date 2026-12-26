#!/bin/bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
scratch_template=$(mktemp -d "/tmp/roost-m6-service.XXXXXX")
scratch=$(cd "$scratch_template" && pwd -P)
# Keep Roost's app/socket/state paths short while making this private fixture
# the Rust temp root used by the disposable-only installer.
export TMPDIR="$scratch"
app="$scratch/source/Roost Disposable.app"
helper="$app/Contents/Library/LoginItems/Roost Notifications.app"
state="$scratch/state with spaces"
install_root="$scratch/installed root"
installed="$install_root/Roost.app"
keep=${KEEP_M6_SERVICE_TEST:-0}
service_label='(not assigned yet)'
test_completed=0

cleanup() {
  local exit_status=$?
  trap - EXIT INT TERM
  if [[ "$test_completed" == 1 && "$exit_status" == 0 && ! -e "$installed" && -f "$state/roost.sqlite3" ]]; then
    if [[ "$keep" == 1 ]]; then
      printf 'Disposable service fixture retained at: %s\n' "$scratch"
    else
      rm -rf -- "$scratch"
    fi
    return
  fi

  # Never replay a mutation or remove evidence from an EXIT/signal trap. A
  # failed, interrupted or uncertain operation keeps the whole fixture so its
  # exact launchd label, operation record, bundle and state remain inspectable.
  printf 'Disposable service fixture retained at: %s\n' "$scratch" >&2
  printf 'Exact test service label: %s\n' "$service_label" >&2
  printf 'No teardown mutation was replayed by the trap. Inspect the saved operation/status and use read-only reconciliation before any deliberate follow-up.\n' >&2
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -m 700 -p "$scratch/source" "$state" "$install_root"

# Build only into this disposable fixture. No installed Roost location, fixed
# production service label, home state directory, or user login preference is
# selected by default.
if [[ "${M6_SERVICE_TEST_SKIP_BUILD:-0}" != 1 ]]; then
  (cd "$repo_root/apps/desktop" && env \
    -u APPLE_CERTIFICATE -u APPLE_CERTIFICATE_PASSWORD -u APPLE_CERTIFICATE_PATH \
    -u APPLE_ID -u APPLE_PASSWORD -u APPLE_TEAM_ID \
    -u APPLE_API_ISSUER -u APPLE_API_KEY -u APPLE_API_KEY_PATH \
    -u APPLE_APPLICATION_SPECIFIC_PASSWORD -u APPLE_PROVIDER_SHORT_NAME \
    -u TAURI_SIGNING_PRIVATE_KEY -u TAURI_SIGNING_PRIVATE_KEY_PATH \
    -u TAURI_SIGNING_PRIVATE_KEY_PASSWORD APPLE_SIGNING_IDENTITY=- \
    npm run tauri -- build --bundles app \
      --config '{"bundle":{"active":true,"macOS":{"signingIdentity":"-"}}}')
  (cd "$repo_root" && cargo build --release -p roost-daemon -p roost-cli --features roost-cli/m6-disposable-controller)
  swift build --package-path "$repo_root/apps/notification-helper" --scratch-path "$scratch/swift" -c release
  helper_bin=$(swift build --package-path "$repo_root/apps/notification-helper" --scratch-path "$scratch/swift" -c release --show-bin-path)/RoostNotificationHelper
else
  helper_bin=${M6_SERVICE_TEST_HELPER_BIN:-}
  if [[ -z "$helper_bin" ]]; then
    printf 'M6_SERVICE_TEST_SKIP_BUILD=1 requires M6_SERVICE_TEST_HELPER_BIN pointing to an already built helper.\n' >&2
    exit 64
  fi
fi
source_app="$repo_root/apps/desktop/src-tauri/target/release/bundle/macos/Roost.app"
[[ -d "$source_app" && -x "$repo_root/target/release/roost" && -x "$repo_root/target/release/roost-daemon" && -x "$helper_bin" ]]
ditto "$source_app" "$app"
mkdir -p "$app/Contents/Helpers" "$app/Contents/Library/LaunchAgents" "$helper/Contents/MacOS"
install -m 755 "$repo_root/target/release/roost" "$app/Contents/Helpers/roost"
install -m 755 "$repo_root/target/release/roost-daemon" "$app/Contents/Helpers/roost-daemon"
install -m 755 "$helper_bin" "$helper/Contents/MacOS/RoostNotificationHelper"

bundle_uuid=$(uuidgen | tr '[:upper:]' '[:lower:]')
bundle_id="dev.roost.m6.disposable.$bundle_uuid"
service_label="$bundle_id.daemon"
printf 'Disposable service label: %s\n' "$service_label"
plist_name="$service_label.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier $bundle_id" "$app/Contents/Info.plist"
python3 - "$helper/Contents/Info.plist" "$bundle_uuid" <<'PY'
import plistlib, sys
path, value = sys.argv[1:]
with open(path, "wb") as stream:
    plistlib.dump({
        "CFBundleIdentifier": "dev.roost.m6.disposable.notifications." + value,
        "CFBundleExecutable": "RoostNotificationHelper",
        "CFBundlePackageType": "APPL",
        "CFBundleName": "Roost Notifications",
        "CFBundleDisplayName": "Roost Notifications",
        "CFBundleShortVersionString": "0.1.0",
        "CFBundleVersion": "0.1.0",
        "LSMinimumSystemVersion": "13.0",
        "LSUIElement": True,
    }, stream)
PY
python3 - "$app/Contents/Library/LaunchAgents/$plist_name" "$service_label" "$state" <<'PY'
import plistlib, sys
path, label, state = sys.argv[1:]
with open(path, "wb") as stream:
    plistlib.dump({
        "Label": label,
        "BundleProgram": "Contents/Helpers/roost-daemon",
        "ProgramArguments": [
            "Contents/Helpers/roost-daemon", "--state-dir", state,
            "--startup-source", "login-agent",
        ],
        "RunAtLoad": True,
    }, stream)
PY

codesign --force --sign - "$app/Contents/Helpers/roost"
codesign --force --sign - "$app/Contents/Helpers/roost-daemon"
codesign --force --sign - "$helper/Contents/MacOS/RoostNotificationHelper"
codesign --force --sign - "$helper"
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app"

# Installation and session lifecycle use unique disposable paths. Login
# registration mutations are deferred and absent from this slice.
"$repo_root/target/release/roost" service disposable install "$app" "$state" "$installed"
"$installed/Contents/Helpers/roost" service disposable status "$installed" "$state"
if [[ "${M6_SERVICE_TEST_FAIL_AFTER_INSTALL:-0}" == 1 ]]; then
  printf 'Injected failure after install; preserving fixture for inspection.\n' >&2
  exit 70
fi
"$installed/Contents/Helpers/roost" service disposable start "$installed" "$state"
"$installed/Contents/Helpers/roost" service disposable status "$installed" "$state"
if [[ "${M6_SERVICE_TEST_HOLD_RUNNING:-0}" == 1 ]]; then
  printf 'Injected hold after successful start; preserving running fixture for lifecycle verification.\n' >&2
  exit 71
fi
"$installed/Contents/Helpers/roost" service disposable stop-now "$installed" "$state"
"$installed/Contents/Helpers/roost" service disposable status "$installed" "$state"
"$installed/Contents/Helpers/roost" service disposable uninstall-app "$installed" "$state"
[[ ! -e "$installed" && -f "$state/roost.sqlite3" ]]
test_completed=1
printf 'Disposable install/session/teardown path passed; persistent test state was preserved outside the app.\n'
printf 'Login registration mutations are deferred and were not run.\n'
