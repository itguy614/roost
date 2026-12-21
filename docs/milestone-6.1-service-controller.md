# Milestone 6.1 — Integrated service controller foundation

**Scope:** first reviewable implementation slice. Read-only status, pure operation planning, path/custody validation, and testable serialization only. No install, service registration, bootstrap/bootout, login preference, repair, uninstall, or user-data mutation is implemented here.

The target remains one version-matched `Roost.app` with GUI, daemon, CLI, and notification helper bundled together. Install is planned for `~/Applications/Roost.app`; mutable state remains `$HOME/Library/Application Support/Roost`. The daemon alone owns worker and scheduler lifecycle. GUI Quit must not stop the daemon, notification helper, workers, or schedulers.

## Identity and observation contract

The fixed service identity is label `dev.roost.daemon`, plist `dev.roost.daemon.plist`, app identifier `dev.roost.desktop`, and installed bundle path `~/Applications/Roost.app`. The plist is expected under `Contents/Library/LaunchAgents` and uses the reviewed bundle-relative `BundleProgram` for `Contents/Helpers/roost-daemon`. The app contains `Contents/Helpers/roost` and `Contents/Library/LoginItems/Roost Notifications.app`.

Status is a set of independent observations, never one inferred boolean:

| Observation | Values | Evidence |
| --- | --- | --- |
| Installed app | absent, verified, invalid, unknown | Fixed path; no symlink traversal; expected bundle identifier, executable layout, ownership and code signature details when observable. |
| Service Management | not registered, enabled, requires approval, not found, unavailable/unknown | Read-only `SMAppService` status for the exact embedded plist. A missing app/plist or a process outside the installed bundle is unavailable, not “not registered.” |
| launchd job | absent, loaded (PID/program when present), unknown | Read-only query of only `gui/<uid>/dev.roost.daemon`; classify known absence separately from permission, parse, or command failures. |
| Daemon IPC | unavailable, protocol-compatible (PID/version/startup state), incompatible, unknown | Existing private socket validation, peer UID check, `daemon.hello`, and `daemon.status`. Never start the daemon to make status succeed. |
| Process/job correlation | matched, mismatch, incomplete | A loaded exact-label PID must equal the fresh daemon IPC PID; program path must match the verified bundle executable. Any mismatch is conflict/unknown, never healthy. |
| Daemon login intent | `unavailable(not_persisted)` in this slice | Kept distinct from observed Service Management registration; this slice does not create or infer a user preference. A later contract must define the durable opt-in setting and reconciliation. |
| Service Management registration | not registered, enabled, requires approval, not found, unavailable/unknown | Read-only observation only. Registration is not exposed as a separate inferred user-intent field. |
| Notification helper | independently observed or unavailable | Daemon helper status is supplemental; helper delivery and lifecycle remain independent. “Running” does not imply macOS presented a notification. |

The status projection carries one single-shot observation timestamp plus an independent state or error for each source; it does not claim per-source timestamps. `requiresApproval` is never treated as stopped permission to bootstrap. An IPC endpoint without the exact managed launchd job is reported as unmanaged/conflicting; it is not adopted or stopped. Registered/enabled with no running job is an enabled-but-stopped state. A job without matching healthy IPC is unhealthy. Unknown source state remains unknown.

## Read-only integration boundaries

- `roost service status` is read-only and works while the daemon is unavailable; it reports service observations and does not start a daemon. Optional daemon detail comes from ordinary IPC to the configured state directory.
- The desktop receives the same typed observation through a Tauri command. UI controls are not part of this slice.
- Status calls are single-shot and bounded; there is no polling loop. Native inspection uses explicit executable/argument pairs, exact label/path constants, output limits, and deadlines. It never invokes a shell.
- `SMAppService` is queried only when the current process is demonstrably executing inside the fixed installed app and the exact bundled plist exists. Development executables or missing layout report that registration status is unavailable.
- CLI and desktop callers may observe concurrently. They do not perform cross-process mutations in this slice. The next mutation contract must specify one private per-user maintenance lock shared by GUI and CLI, not rely on an in-process mutex.

## Lifecycle planning and mutation contract for review

This table defines the proposed future operation. The current PR may encode/test a pure plan but does not execute a row.

| Operation | Required preconditions | Ordered operation | Failure and recovery |
| --- | --- | --- | --- |
| Install | Valid destination parent owned by user; fixed target absent; no conflicting exact-label job, live unmanaged daemon, symlink, or unrelated target | Acquire shared maintenance lock; stage on destination volume; verify bundle and plist/signature; atomic placement; read back identity | Leave existing state untouched. Remove only staged content proven owned by this operation. Any uncertain target/custody retains artifacts and fails closed. |
| Start this session | Installed bundle and plist verified; `SMAppService` not `requiresApproval`; no foreign daemon/job; explicit Start request | Acquire maintenance lock; verify current app/daemon identity; bootstrap only the exact validated session descriptor or registered exact job; await launchd/IPC PID and protocol match | No second start on ambiguity. Preserve login setting. Timeout reports uncertain and triggers read-only reconciliation; no retry with another identity. |
| Enable daemon login | Installed bundle/plist identity verified; no conflicting process; explicit consent; no `requiresApproval`/revocation | Acquire lock; register exact `SMAppService` LaunchAgent; observe registration, launchd and IPC separately | On consent denial/approval required, do not bootstrap directly. Retain evidence and current state; no automatic retry loop. |
| Stop now | Exact service job and PID/program verified; current identity is not foreign; guardian/worker/scheduler cleanup can be confirmed | Acquire lock; boot out the exact service using reviewed control path; wait boundedly for daemon and owned descendants/leases to quiesce; verify IPC closure and PID identity absence | If any custody/cleanup is unknown, retain app/data/service artifacts and report blocked; never kill by process name or PID alone. Login intent is unchanged. |
| Disable daemon login | Exact registered service identity verified; explicit request | Acquire lock; unregister exact service; verify Service Management state and actual process/job separately | Since unregister can terminate a running LaunchAgent, preserve diagnostics and reconcile process custody. Never claim complete on registration status alone. |
| Uninstall app | Exact install, code, service and process custody verified; daemon stopped/cleaned; helper shutdown protocol independently verified; explicit request | Acquire lock; disable/unregister exact service; verify shutdown and lease release; remove only verified app/shim; retain state and user data | Any unknown identity or incomplete cleanup blocks destructive deletion. Preserve app, service files and data. |
| GUI Quit | No service action | Release window-only work and desktop connections | Daemon, helper, workers, schedulers, desired project state, and login settings remain unchanged. |

Session Start and login Enable are separate choices. Stop-now does not clear an enabled login setting. Unregister is distinct from bootout. No operation starts workers or schedulers except normal daemon behavior from preserved user/project intent, and installation itself does not enable any login/start setting. There is no adoption of manually launched daemons and no bypass of denied/revoked approval.

All mutation-bearing requests must serialize through the shared maintenance lock. The lock is per-user, restrictive, and validated without following symlinks. The operation owns an explicit id and durable phase record before touching files. Before a later implementation uses destructive filesystem actions, it must use descriptor-relative/no-follow operations or equivalent race-resistant validation; a preflight `symlink_metadata` check alone is insufficient.

## Finite daemon recovery contract

The existing proposal's provisional policy remains: five unverified starts in a rolling ten-minute window; reset only after five continuous minutes healthy; persistent fault at the next failed start until explicit repair. A durable ledger must be committed before database, migration, or supervisor startup. Corrupt/unwritable ledger means fault, never zero. Deliberate stop does not charge or relaunch. Keep automatic `KeepAlive`/relaunch off until failure modes before ledger entry have a genuinely finite external bound. A status-only fault mode must reject mutations and start no workers, schedulers, watchers, probes, or notification delivery. Repair resets only the start ledger after validation; it preserves project/login intent, receipts, and notification history.

## Risk and test matrix

| Area | Read-only/pure tests in this slice | Mutation-bearing/native tests required before implementation acceptance |
| --- | --- | --- |
| Fixed identity | Exact app/plist/label names; reject unexpected bundle IDs and path shapes | Verify exact production/development signed code identity and designated requirement. |
| Paths/custody | Missing path vs invalid path; symlink components; wrong owner/mode; hard links where relevant; canonical root containment | Descriptor-relative race tests around replace/remove; unrelated target remains byte-identical. |
| Status consistency | Every registration × job × IPC combination, unknown/error preservation, PID/program mismatch, incompatible daemon | Disposable real SMAppService consent/revocation, launchd job and IPC PID match. |
| Process identity | Absent/present/unknown distinction; PID reuse/start-time mismatch | Exact executable path, start identity, process group, guardian lease, worker/scheduler cleanup. |
| Operation planning | Install, session start, login enable/disable, stop-now, uninstall and GUI Quit preconditions and refusals | Denied/required/revoked approval; enabled-but-stopped; logout/login; relocation; registration/unregister failures. |
| Serialization | Concurrent in-process callers produce one owner and explicit busy result; lease releases on drop/error | GUI/CLI cross-process lock races, stale lock recovery, process crash while holding maintenance lock. |
| Failure recovery | Pure phase transition table; no next action after unknown observation | Finite restart ledger including loader/signature/permission failures before ledger entry; crash injection and repair invariants. |
| Lifecycle independence | Plan for GUI Quit includes no service action | Verify daemon, helper, worker and scheduler process identity unchanged after GUI close/quit. |

Tests must preserve the established four-thread workspace baseline and assertions. New platform fixtures use disposable app bundles, isolated state and unique labels. No personal install, state or login preference is touched before an independently accepted mutation contract and owner authorization for that environment.

## Current limits and open gates

PR #44 established only disposable ad-hoc feasibility on one Apple Silicon macOS 26.6.2 host. This foundation does not prove consent/revocation, logout/login, production application identity, public signing/notarization, Intel, macOS 13, sleep/wake, helper replacement, install/upgrade, or release. Issues #6/#7/#11 and every existing budget/gate remain open. In particular preserve daemon CPU 5%, combined backend CPU 12%, daemon RSS 50 MB, ordinary IPC p95 100 ms, storage/retention limits, and accepted tray limits.
