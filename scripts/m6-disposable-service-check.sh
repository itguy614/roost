#!/bin/bash
set -euo pipefail

repo_root=$(cd "$(dirname "$0")/.." && pwd)
prepare_login_fixture=${M6_LOGIN_PREFLIGHT_PREPARE_ONLY:-0}
if [[ "$prepare_login_fixture" != 0 && "$prepare_login_fixture" != 1 ]]; then
  printf 'M6_LOGIN_PREFLIGHT_PREPARE_ONLY must be 0 or 1.\n' >&2
  exit 64
fi
if [[ "$prepare_login_fixture" == 1 ]]; then
  if [[ "${M6_SERVICE_TEST_SKIP_BUILD:-0}" == 1 ]]; then
    printf 'Login-preflight preparation requires a fresh version-matched build.\n' >&2
    exit 64
  fi
  real_uid=$(/usr/bin/id -ru)
  effective_uid=$(/usr/bin/id -u)
  real_gid=$(/usr/bin/id -rg)
  effective_gid=$(/usr/bin/id -g)
  if [[ "$real_uid" == 0 || "$effective_uid" == 0 || \
        "$real_uid" != "$effective_uid" || "$real_gid" != "$effective_gid" || \
        -n "${SUDO_UID:-}" || -n "${SUDO_USER:-}" || -n "${SUDO_COMMAND:-}" ]]; then
    printf 'Login-preflight fixture preparation requires the ordinary non-elevated current account.\n' >&2
    exit 77
  fi
fi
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
login_fixture_prepared=0
service_label='(not assigned yet)'
test_completed=0

cleanup() {
  local exit_status=$?
  trap - EXIT INT TERM
  if [[ "$prepare_login_fixture" == 1 && "$login_fixture_prepared" == 1 && "$exit_status" == 0 ]]; then
    printf 'Read-only-preflight fixture preserved for independent context review at: %s\n' "$scratch"
    printf 'No daemon start, launchctl bootstrap/bootout, registration, or unregistration was performed.\n'
    return
  fi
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
# registration mutations are deferred and absent from this slice. The
# preparation-only mode exits here after pinning the app and fixture, before
# any daemon/session-service lifecycle operation.
install_evidence="$scratch/install-result.json"
"$repo_root/target/release/roost" service disposable install "$app" "$state" "$installed" > "$install_evidence"
cat "$install_evidence"
if [[ "$prepare_login_fixture" == 1 ]]; then
  user_name=$(/usr/bin/id -un)
  effective_home=$(python3 -c 'import os,pwd; print(os.path.realpath(pwd.getpwuid(os.getuid()).pw_dir))')
  group_names=$(/usr/bin/id -Gn "$user_name")
  is_admin=0
  if [[ " $group_names " == *" admin "* ]]; then
    is_admin=1
  fi
  gui_domain_available=0
  if /bin/launchctl print "gui/$effective_uid" >/dev/null 2>&1; then
    gui_domain_available=1
  fi
  macos_version=$(/usr/bin/sw_vers -productVersion)
  gui_arch=$(uname -m)
  helper_identifier=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$helper/Contents/Info.plist")
  descriptor="$installed/Contents/Library/LaunchAgents/$service_label.plist"
  descriptor_sha256=$(/usr/bin/shasum -a 256 "$descriptor" | /usr/bin/awk '{print $1}')
  install_record="$state/disposable-install.json"
  install_pin=$(python3 - "$install_record" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as source:
    value = json.load(source)
for field in (
    "schema_version", "bundle_identifier", "service_label", "manifest_fingerprint",
    "bundle_device", "bundle_inode", "bundle_parent_device", "bundle_parent_inode",
    "state_device", "state_inode", "install_operation_id", "installed_at_unix_ms",
):
    print(f"{field}: {value[field]}")
PY
)
install_record_sha256=$(/usr/bin/shasum -a 256 "$install_record" | /usr/bin/awk '{print $1}')
  state_snapshot=$(python3 - "$state" <<'PY'
import hashlib, os, stat, sys
root = sys.argv[1]
metadata = os.lstat(root)
print(f"state directory: mode={stat.S_IMODE(metadata.st_mode):04o} uid={metadata.st_uid}")
for name in sorted(os.listdir(root)):
    path = os.path.join(root, name)
    item = os.lstat(path)
    digest = "not-regular"
    if stat.S_ISREG(item.st_mode):
        with open(path, "rb") as source:
            digest = hashlib.sha256(source.read()).hexdigest()
    print(f"{name}: mode={stat.S_IMODE(item.st_mode):04o} uid={item.st_uid} bytes={item.st_size} sha256={digest}")
PY
)
  code_identities=""
  for code_path in \
    "$installed" \
    "$installed/Contents/Helpers/roost" \
    "$installed/Contents/Helpers/roost-daemon" \
    "$installed/Contents/Library/LoginItems/Roost Notifications.app" \
    "$installed/Contents/Library/LoginItems/Roost Notifications.app/Contents/MacOS/RoostNotificationHelper"; do
    code_summary=$(/usr/bin/codesign -dv --verbose=4 "$code_path" 2>&1 | /usr/bin/awk '/^(Identifier|CDHash|Signature|TeamIdentifier)=/')
    code_identities+=$'\n'"$code_path"$'\n'"$code_summary"
  done
  manifest_fingerprint=$(python3 - "$install_evidence" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf-8") as source:
    print(json.load(source)["manifest"]["fingerprint"])
PY
)
  review_file="$scratch/fixture-review.txt"
  umask 077
  cat > "$review_file" <<EOF
Milestone 6.1 disposable login-preflight fixture preparation
Source revision: $(git -C "$repo_root" rev-parse HEAD)
macOS product version: $macos_version
architecture: $gui_arch
real/effective UID: $real_uid/$effective_uid
real/effective GID: $real_gid/$effective_gid
account is in admin group: $is_admin
current account home (private local evidence): $effective_home
GUI launchd domain available: $gui_domain_available
bundle path: $installed
bundle identifier: $bundle_id
helper path: $installed/Contents/Library/LoginItems/Roost Notifications.app
helper bundle identifier: $helper_identifier
state root: $state
installation parent: $install_root
service label: $service_label
manifest fingerprint: $manifest_fingerprint
LaunchAgent descriptor SHA-256: $descriptor_sha256
install record SHA-256: $install_record_sha256
preflight state-root snapshot (names, ownership, mode, size, digest):
$state_snapshot
install pin fields:
$install_pin
ad-hoc code identity summaries:$code_identities
manifest and install result: $install_evidence

Preparation boundary:
- Built ad-hoc signed app/CLI/daemon/helper from this source revision.
- Installed only into the private temporary fixture. install-only required the exact generated service label to be absent before it pinned this bundle/state.
- No daemon was started. No Service Management register/unregister, launchctl bootstrap/bootout/kickstart, production state access, or existing login-item query occurred.
- The later preflight command must run from the installed bundled CLI, with these expected account values, only after independent review:
  TMPDIR="$scratch" "$installed/Contents/Helpers/roost" service disposable login-preflight "$installed" "$state" --expected-uid "$effective_uid" --expected-home "$effective_home"

Read-only review and cleanup plan:
1. Review this exact manifest fingerprint, app/helper IDs, service label, pinned install record, UID/home and GUI-domain result.
2. Only after context review, invoke the bounded login-preflight command above. Preserve its raw private output and submit a redacted projection.
3. Do not start the daemon or register/unregister the job. If any observation is unavailable or uncertain, preserve the complete fixture and evidence.
4. For cleanup, first perform a fresh read-only observation of only this exact service label and fixture custody. If no job/process/owner/IPC remains, use the existing exact-pinned disposable uninstall path, then remove only this temporary fixture after confirming no service mutation occurred. Never clean up an uncertain operation automatically.
EOF
  chmod 600 "$review_file" "$install_evidence"
  login_fixture_prepared=1
  printf 'Fixture review evidence: %s\n' "$review_file"
  exit 0
fi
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
