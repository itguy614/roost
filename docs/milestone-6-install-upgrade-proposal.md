# Milestone 6 — Install, LaunchAgent, Upgrade, and Release Proposal

**Status:** Revised documentation proposal for independent architecture review. No production installer/service integration, updater, signer change, acceptance-budget change, or release is authorized by this document.

## Goal and recommendation

Deliver a trustworthy per-user macOS installation of Roost v0.1 with independent GUI, daemon, and notification-helper lifecycles; safe LaunchAgent registration and recovery; transactional upgrades; and a verified signed release path. Start with an installable personal-testing build on the current Apple Silicon host, then complete service/security and upgrade recovery, then finish the Intel/minimum-macOS and release matrix. A personal build is not a public release and does not close platform gates.

Use a user-owned app installation and user LaunchAgent. No root daemon, privileged helper, project-level service manager, shell-profile modification, or GUI-owned process supervisor. The service manager controls only the daemon process; `roost-daemon` remains the sole owner of workers and schedulers. The standalone notification helper retains its independent singleton lock, journal, reconnect behavior, and OS permission state.

For service registration, recommend the **hybrid public Service Management model**:

- Use `SMAppService.agent(plistName:)` to register/unregister the bundled daemon LaunchAgent for explicit daemon login intent and to read Service Management approval status.
- Use `launchctl bootstrap`/`bootout` with the exact embedded plist only for explicitly requested current-session start/stop while login intent is off, or to stop/restart a currently registered job without changing its login registration.
- Observe registration/approval, launchd job state, and daemon IPC health independently. Never equate one with another.

A disposable macOS spike supports this direction; the production controller and full user-state transition matrix still require review and implementation tests. No real Roost service or login item was registered in the spike.

## Existing implementation facts

- `SPEC.md` proposes macOS 13+ and Apple Silicon/Intel, a per-user LaunchAgent, independent GUI and daemon login behavior, and explicit project autostart.
- `roost_ipc::state_dir()` defaults on macOS to `$HOME/Library/Application Support/Roost`. The daemon creates a mode-0700 user-owned state directory, a mode-0600 socket, checks peer UID, rejects root, and stores SQLite there.
- `roost-daemon` handles SIGTERM and SIGINT by running its bounded supervised-process shutdown path. There is no public daemon shutdown IPC method; the CLI currently expects a daemon already running.
- The desktop identifier is `dev.roost.desktop`; the helper build defaults to `dev.roost.notifications`. The helper's bundle identity and signing requirement affect notification permission eligibility and journal continuity.
- Tauri bundling is disabled in `apps/desktop/src-tauri/tauri.conf.json`; the optimized development app is ad-hoc signed. No LaunchAgent installer or updater is implemented.

These facts are not evidence that a packaged, signed, or LaunchAgent-managed Roost installation works.

## Owner-approved product decisions

All eight owner decisions are recorded in the PR #43 discussion:

1. Retain `dev.roost.desktop` and `dev.roost.notifications` for the first installable personal-testing build. Freeze final production identifiers and signing requirement before public distribution; later identity migration requires separate review. Do not infer notification permission continuity from bundle IDs or ad-hoc signing alone.
2. Use fixed per-user `~/Applications/Roost.app` initially; explicitly repair/reinstall after relocation. No root or system-wide installation. Preserve the existing state directory and never silently start a second daemon or overwrite unrelated content.
3. Keep GUI login launch, daemon login startup, current-session service start/stop, per-project autostart, and helper lifecycle separately opt-in and observable. Installation alone enables none of them.
4. Permit automatic daemon recovery after unexpected failure only with a finite crash-loop cutoff/fault state, verified guardian/process ownership, no duplicate workers/schedulers, and no restart after deliberate stop. A launchd throttle alone does not satisfy the cutoff.
5. Bundle the version-matched CLI and offer an explicit optional user-owned shim at `~/Library/Application Support/Roost/bin`. Never edit shell profiles/PATH, overwrite unrelated entries, or use root. Validate shim ownership, target, and version; remove only a verified Roost-managed entry.
6. Keep a bounded previous app version and a consistent private SQLite backup. Automatic pre-operational rollback requires a durable maintenance journal, quiescence, matching app/schema pair, and no accepted external effects, mutations, jobs, or notification submissions since backup. After operational commit, no silent data rewind; use separately reviewed recovery/roll-forward. Preserve helper journal/lineage/receipts, service/project intent, and prior login intent.
7. Use an authorized Developer ID identity if available; otherwise a clearly labeled local development-signed personal build is acceptable. Check credentials without exposing them. Public distribution still requires Developer ID, hardened runtime, notarization/stapling and release acceptance.
8. Keep macOS 13+ and Apple Silicon/Intel as development targets. Personal testing is only claimed on the verified host. Do not claim minimum OS or Intel support without the matrix.

## Service registration spike — 2026-12-18

A disposable Swift app and four unique test LaunchAgent labels (three Service Management registrations and one session-only direct LaunchAgent) were created under a temporary directory on Apple Silicon macOS 26.6.2 (25G83). The test app was ad-hoc signed. The only registered service labels used the `dev.roost.m6.*` test prefix; no Roost app, `dev.roost.desktop`, `dev.roost.notifications`, real daemon, user data, or production LaunchAgent was touched. Each test bundle and service was unregistered/booted out and its temporary files removed.

Observed behavior:

- `SMAppService.agent(plistName:)` found the LaunchAgent plist inside `Contents/Library/LaunchAgents`. Before registration, status was `notFound`; `register()` returned successfully, status became `enabled`, and the bundled test agent ran immediately. `launchctl print` showed it as a Service Management-owned GUI-domain job.
- `launchctl bootout gui/<uid>/<label>` stopped/unloaded the running test job. `SMAppService.status` remained `enabled`, distinguishing retained login registration/eligibility from current-session execution.
- After the job was absent, direct `launchctl bootstrap gui/<uid> <embedded-plist>` loaded the same job for the current session; `launchctl print` showed it running. This supports a separate current-session start operation without changing the SMAppService registration.
- `SMAppService.unregister()` returned `notRegistered`; `launchctl print` then reported no service after termination completed.
- A separate non-SMAppService job loaded from a disposable plist with `launchctl bootstrap`, ran, and stopped on `bootout`; a subsequent `launchctl print` found no service. This is the measured session-only path.
- `launchctl print-disabled` displayed `enabled` overrides for four temporary test labels after unregister, while `SMAppService.status` was `notRegistered` and `launchctl print` found no job. The test did not interpret or clear these system-maintained test-label entries. They are not Roost labels or an active service. The session-only direct-bootstrap test did not call Service Management registration.

This validates only basic public API/CLI behavior on this host. It does **not** verify System Settings revocation/`requiresApproval`, logout/login, relocation, the production app's nested code layout, CLI shim bundle discovery, Intel/macOS 13, crash-loop policy, or data migration. Do not extrapolate the ad-hoc test signature to permission continuity or distribution. See [Apple's SMAppService API](https://developer.apple.com/documentation/servicemanagement/smappservice), [`register()` behavior](https://developer.apple.com/documentation/servicemanagement/smappservice/register%28%29), and [service status values](https://developer.apple.com/documentation/servicemanagement/smappservice/status-swift.enum).

## Recommended packaging and installation model

### Personal-testing phase

1. Produce one versioned `Roost.app` containing the Tauri GUI, `Contents/Helpers/roost`, `Contents/Helpers/roost-daemon`, and the notification helper as `Contents/Library/LoginItems/Roost Notifications.app`. The disposable packaging spike verifies this arm64 layout and nested ad-hoc signatures. Distribution signing remains unverified. Sign nested code before the containing app and verify the complete bundle with `codesign --verify --strict --deep`.
2. Install per user at `~/Applications/Roost.app` without administrator privileges. Treat this as the first supported location. Detect relocation and require explicit repair/reinstall; never silently rewrite service paths or start a second daemon.
3. Keep mutable state at `$HOME/Library/Application Support/Roost`. Preserve the database, helper journal, socket, locks, service ledger, and logs across upgrades. Ordinary app uninstall never removes data; data removal would be a separate explicit operation and needs its own reviewed recovery behavior.
4. Embed the persistent-login LaunchAgent plist under `Contents/Library/LaunchAgents`. Use `BundleProgram` with the app-relative `Contents/Helpers/roost-daemon` path; Apple documents this key for `SMAppService`-installed plists and it avoids a per-user absolute app path. Do not embed `$HOME` or the state directory in the signed general plist. The daemon resolves its default state from the launching user's `HOME` as `$HOME/Library/Application Support/Roost`. The disposable ad-hoc follow-up demonstrated the actual bundled daemon launching by `BundleProgram` under `SMAppService`; the exact final production identity/signing and consent/login transition matrix remain unverified. Keep the plist and app user-owned; use a minimal environment and never source shell startup files or put project data/secrets in the plist.
5. Keep install-only distinct from GUI login, daemon login, current-session daemon start, helper start, and project autostart. No default consent to any of these is implicit.

No Homebrew formula, privileged `.pkg`, automatic updater, or public DMG is part of the personal-testing slice. Later choose a signed/notarized drag-install DMG or signed package, still without root-owned daemon state or a privileged service.

### LaunchAgent state and operations

`SMAppService.status` is a registration/approval observation, not a process-running check. Combine it with `launchctl print` for the exact label and a fresh daemon IPC check. Do not infer a healthy daemon from a registered or loaded job. `requiresApproval`, errors and missing service records are distinct visible states. Never bypass revoked/required System Settings approval by bootstrapping another copy.

| User/service state | Persistent login intent | Current job / IPC observation | Safe interpretation and action |
|---|---|---|---|
| Not installed | Off | No managed job expected | No service action; do not touch unrelated labels or data. |
| Installed, off | Off | No job, daemon disconnected | Normal installed-but-stopped state. Install alone has not enabled login. |
| Session-only running | Off | Exact temporary job loaded; daemon IPC healthy | Started explicitly for this GUI session by direct bootstrap. `bootout` stops it; no next-login start is promised. |
| Login-enabled, running | On and Service Management enabled | Job loaded; daemon IPC healthy | Login registration and current daemon operation are both observed. |
| Login-enabled, stopped now | On and Service Management enabled | Job booted out; daemon disconnected | Current-session stop only. Preserve login intent for a later login; a deliberate Start reboots the exact job. |
| Approval required/revoked | Registered but `requiresApproval` | Job may be absent or inactive | Show approval-needed; offer System Settings. Do not launch around consent. Actual state transition needs isolated-user verification. |
| Registered but unhealthy | On/eligible | Job loaded but IPC absent, stale, or incompatible | Show service and daemon health separately. Do not bootstrap a duplicate or claim running. Repair is explicit. |
| Unmanaged/manual daemon | No verified Roost job | Daemon socket responds but launchd ownership is absent/unknown | Report unmanaged. Do not adopt, stop, or create another instance without an explicit reviewed transfer procedure. |
| Custody/path uncertain | Unknown | Conflicting PID, lock, plist, signature, owner, or symlink | Fail closed. Do not kill, rename, uninstall, or reset state. Provide diagnostic next steps. |
| Uninstall | Off after unregister/bootout | Confirmed stopped and cleaned | Remove only verified Roost-managed app/shim/service registration. Preserve user data and unrelated files. |

For the recommended hybrid controller, use `SMAppService.register()` only after explicit daemon-login consent; the API starts the agent immediately and enables subsequent-login registration subject to user approval. For current-session-only Start, use direct bootstrap without SMAppService registration. For Stop-now with login intent retained, boot out the exact service; the spike observed that registration status remained enabled. A fresh Start may bootstrap the exact embedded plist again. Uninstall unregisters the persistent service or boots out the temporary session job, then verifies absence and process cleanup.

GUI login uses its own explicit opt-in and must not be coupled to daemon or project startup. Per-project autostart remains existing, separate configuration. The helper's launch and login policy must be specified separately and remain independent of GUI Quit. A session-only descriptor uses an exact validated absolute `Program` path and separate `ProgramArguments` values; it may include a dynamically resolved `--state-dir` value outside the bundle. It is generated for the current session and is not installed in the general signed app.

### Finite daemon recovery

A throttle is only rate limiting. Recommend a durable daemon-start attempt ledger in the private Roost state directory, updated atomically at process entry before database/migration/supervisor startup. Initial policy proposal: permit five unverified starts in any rolling ten-minute window; reset the count only after five continuous minutes in a healthy daemon state (schema available, socket/IPC serving, guardian/process custody reconciled, no duplicate ownership). At the sixth unverified start in that window, enter a persistent fault state until an explicit repair action; do not auto-clear after time passes. **Keep automatic launchd `KeepAlive` and relaunch disabled in the first package/controller until finite termination is implemented and proven against permanent startup failures.** User-authorized login start remains one explicit start, not permission for unbounded recovery.

In fault state, the daemon remains available for a minimal status/repair path but starts no workers, schedulers, queue probes, watchers, or notification delivery, and rejects mutations. `roost service status` reports the fault and observed launchd/IPC state; `roost service repair` requires an explicit user action and validation, then resets only the restart ledger. It must not reset project intent, receipts, helper journal, or login intent. A corrupt or unwritable ledger fails closed to fault state; it is never interpreted as a zero count. If the executable cannot reach the ledger code at all (for example a signature/loader failure), the operator must repair/reinstall; do not claim the in-process cutoff covered this case. Launchd throttling remains a secondary OS safeguard, not the finite budget.

The daemon still owns worker and scheduler lifecycle, guardian reconciliation and duplicate prevention. Launchd is its service manager, not a second worker supervisor. SIGTERM/intentional Stop is recorded as deliberate and must not consume the unexpected-exit budget or trigger relaunch. Tests must prove no infinite relaunch for permanent configuration, lock, schema/migration, permission, and guardian failures; a restart only follows unexpected failure; no duplicate worker/scheduler custody is created; and repair preserves project and login intent.

### First-slice safety requirements

Security is part of the first installer/service slice, not a later hardening phase.

- Canonicalize and validate every managed path and parent; verify user ownership, modes, exact label and code identity. Use descriptor-relative/no-follow checks or equivalent race-resistant operations for destructive file replacement; a one-time symlink preflight is insufficient.
- Serialize install, service, upgrade and uninstall maintenance with one private per-user maintenance lock. Fence GUI/CLI mutations and helper delivery before state-changing maintenance.
- Stage only on the destination volume, use restrictive modes, atomic writes/renames, and verify the staged bundle and service plist before stopping a live daemon.
- Detect manually started or conflicting daemon processes by the existing lock/socket and verified executable/process identity. Never infer ownership from PID/name alone.
- Before Stop/uninstall/replacement, request SIGTERM through launchd, wait for daemon exit and confirmed worker/scheduler cleanup, and verify guardian/lease release. If any identity or cleanup is uncertain, refuse destructive work and retain app, plist, and data.
- Validate optional CLI shim path, owner, target, and version. Never replace an unrelated file, symlink, shell profile, or PATH entry.
- Preserve peer credential checks, private socket mode, receipts, portable-file ownership, helper singleton/journal custody, and no-mutation notification routes.

## Maintenance transaction and rollback boundary

Use an explicit maintenance journal in the private state directory. The implementation proposal should define durable transitions such as `staging → verified → quiescing → quiesced → backup-ready → replacing → migrated → health-checked → operational-commit`, with a recoverable failure record at every transition. Journal writes are atomic, versioned, permission checked, and redact paths or identifiers from ordinary logs.

Before the backup boundary:

1. Acquire the maintenance lock and prevent new GUI/CLI mutations and launch requests from being accepted.
2. Stop helper delivery and release its lock only through a reviewed bounded helper shutdown/control mechanism. Today the helper has a singleton lock and a documented development verified-PID stop procedure, but no installer control command. Do not automate replacement until the shutdown contract is implemented and tested.
3. Stop the daemon through the exact LaunchAgent and wait for verified worker/scheduler process cleanup, no live guardian lease, no pending process replacement, and no uncertain custody. Preserve desired intent without starting it during upgrade.
4. After all writers and externally effective services are quiescent, create a consistent SQLite backup using the SQLite backup API or a verified checkpoint. Never copy the main DB file while WAL may be active. Preflight disk space for current DB, WAL, backup, staged app, and bounded prior version.

During migration and health checking, keep worker/scheduler launch, watcher actions, PHP/queue probes, helper delivery, new mutation receipts, and external job execution disabled. Verify app/schema compatibility, SQLite integrity, protocol/capability readiness, helper journal/lineage/receipt continuity, and service-control state without starting customer work.

Automatic rollback is allowed only before operational commit and only if the maintenance journal proves: the candidate is stopped; process custody is known; no accepted external mutation, job execution, or notification submission occurred after the backup; and the backup and prior app form a matching schema/code pair. Restore the pair atomically and preserve newer diagnostic evidence. Restore the prior daemon-login preference and project desired state without enabling anything that was previously off.

After operational commit, do not silently restore an older DB or cursor: accepted mutations, completed queue jobs, event delivery, and notification submissions may have external effects. Use a separately reviewed roll-forward/recovery operation. The first implementation PR must inject failures around journal writes, file rename, backup, migration, health check, helper shutdown, and crash/restart at every transition.

## Signing and identity

- Retain `dev.roost.desktop` and `dev.roost.notifications` for the first personal build. Verify the actual signing requirement/notification identity; identifiers alone do not guarantee permission continuity. Freeze public production Team ID and designated requirement before distribution.
- Sign nested helper code before the containing app, then sign the outer app. Verify all nested executables and bundles strictly.
- Use authorized Developer ID Application signing, hardened runtime, minimal entitlements, notarization and stapling for public distribution. Ad-hoc signatures are development-only evidence.
- Test URL scheme registration, notification permission, helper replacement, and Launch Services cold/warm activation using the exact signed bundle. Current deep-link and development permission tests do not establish notarized distribution behavior.
- Never commit private keys, provisioning material, notarization credentials, or secrets. Record whether authorized Developer ID/notarization credentials are available without exposing them.

## Proposed reviewable delivery slices

1. **Personal-testing package and service controller:** packaging feasibility, fixed per-user location, versioned GUI/daemon/CLI/helper bundle, approved login/session intent matrix, safe install/status/start/stop/uninstall, optional CLI shim, and a narrow fault-state/reset contract. Safety requirements above apply from the first mutation. Test only disposable state before owner personal install.
2. **Security and lifecycle acceptance:** path/owner/mode/symlink/race tests, exact service identity, unmanaged daemon behavior, approval/revocation states, CLI/GUI concurrency, launchd stop deadline, helper stop, crash-loop cutoff, login/logout, GUI quit, sleep/wake, and guardian/process continuity.
3. **Upgrade/recovery transaction:** maintenance journal, backup capacity and format, atomic app replacement, data/schema compatibility, pre-operational rollback fence, no post-commit rewind, version skew, crash injection, helper journal, permissions and receipt continuity.
4. **Distribution and compatibility:** final signing identity, hardened runtime, notarization/stapling, signed DMG/package decision, Apple Silicon and Intel, minimum OS, System Settings approval, notification continuity, and launchd upgrade behavior.
5. **Reliability and release acceptance:** fixed-concurrency test baseline; Issues #6/#7/#11; multi-day retention/recycling, journal peaks and identity churn; resource envelopes; full 24-hour multi-project soak; and human release approval.

The first personal build may use a properly available Developer ID identity; if not, it may be local development-signed and explicitly labeled. It must not claim public support, signing continuity, or notarized release acceptance.

## Independent review disposition and implementation entry gate

The owner approved all eight product choices above. This revision incorporates the independent review's requested service registration comparison, state matrix, first-slice safety, finite cutoff/fault-state policy, maintenance journal, rollback fences, delivery slices and acceptance matrix. The measured spike is limited to the current Apple Silicon macOS 26 host.

Independent review is requested on these proposed technical contracts before production work:

1. **Service controller:** Approve the hybrid `SMAppService` persistent login registration plus exact direct `launchctl` session controls. Review the spike and require targeted verification of `requiresApproval`/revocation, disabled System Settings, logout/login, relocation, CLI shim, and uninstall before broader personal installation.
2. **Fault cutoff:** Review the initial five-unverified-starts/ten-minute budget, five-minute healthy reset, persistent fault-until-repair behavior, fault-only status path, and nonzero/early executable failure boundary. No reliance on launchd throttle alone.
3. **Maintenance rollback:** Review the durable journal, writer/helper/service quiescence, no-external-effects precondition, matching app/schema pair, bounded backup retention and no post-commit rewind. Set exact byte/space limits only after measuring representative DB/WAL/backup sizes.
4. **First-slice scope:** Confirm race-resistant path/service validation, ownership checks, exact identity, safe shutdown and fail-closed behavior are required in the first install/service mutation slice, not deferred.
5. **Implementation entry gate:** Start with a disposable packaging/service-registration implementation spike and exact bundle layout. Return for independent review before touching the personal install or enabling the real service.

The packaging follow-up is in the [Milestone 6 package/controller spike report](spikes/m6-package-controller.md). The December 18 controlled ad-hoc follow-up verified an actual bundled daemon through `SMAppService` and embedded `BundleProgram` on one arm64 macOS 26.6.2 host, with disposable app identity and state. This is feasibility evidence only. It does not verify Developer ID distribution signing, System Settings consent/revocation, logout/login, Intel/macOS 13, or authorize mutations of the user's real install, state, or login settings.

The public `SMAppService` API is available on macOS 13 and later, but this host-only spike does not establish the product's supported minimum. Preserve the full release matrix.

## Verification and release gates

Preserve the established resource envelope: daemon CPU 5%, incremental queue CPU 7 percentage points, combined backend CPU 12%, daemon RSS 50 MB, ordinary IPC p95 100 ms, and existing storage/retention budgets. PR #42's matched candidate measured 11.959% combined backend CPU, only 0.041 percentage points below the 12% envelope; carry this near-limit observation into integrated testing without raising the budget. Preserve approved tray limits and do not infer an absolute GUI memory ceiling from unmatched samples.

Keep open and mandatory at the appropriate release stage: PR #42's fresh Don't Allow, live permission revocation/restoration, actual Notification Center item click/banner; VoiceOver and physical keyboard/focus; physical trackpad/scrollbar and clipboard checks; historical Dashboard interruption cause; privacy-safe DB and alert reliability; Diagnostics WebKit memory; multi-day storage recycling and journal peaks; repeated queue identity churn; 24-hour soak; Intel and minimum macOS; LaunchAgent login/recovery; physical sleep/wake; Developer ID signing, notarization/stapling and release acceptance. Issues [#6](https://github.com/itguy614/roost/issues/6), [#7](https://github.com/itguy614/roost/issues/7) and [#11](https://github.com/itguy614/roost/issues/11) remain open as applicable. No gate or budget is waived.

No production code, LaunchAgent, installer, signer, updater, UI change, or release artifact is included in this proposal.

## References

- [SPEC.md](../SPEC.md)
- [AGENTS.md](../AGENTS.md)
- [Milestone 6 issue #7](https://github.com/itguy614/roost/issues/7)
- [Service registration spike](spikes/m6-service-registration.md)
- [Native notification lifecycle](native-notifications.md)
- [Milestone 4 contracts](milestone-4-contracts.md)
- [Storage ownership and migrations](storage.md)
- [IPC socket/path implementation](../crates/roost-ipc/src/endpoint.rs)
- [Desktop Tauri bundle configuration](../apps/desktop/src-tauri/tauri.conf.json)
- [Apple SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice)
- [Apple code signing and distribution](https://developer.apple.com/documentation/xcode/creating-distribution-signed-code-for-the-mac/)
