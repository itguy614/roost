# Milestone 6 — Install, LaunchAgent, Upgrade, and Release Proposal

**Status:** Architecture proposal for independent review. This document authorizes no production implementation, signing identity change, acceptance-budget change, or release.

## Goal and recommendation

Deliver a trustworthy per-user macOS installation of Roost v0.1 with independently managed GUI, daemon, and notification helper; safe LaunchAgent lifecycle; recoverable upgrades; and an explicit signed release path. Start with an installable personal-testing build on Apple Silicon, then add security and upgrade guarantees, then complete the Intel/minimum-macOS and release matrix. Do not describe the personal build as a public release or as closing platform gates.

Use a user-owned app installation and user LaunchAgent. No root daemon, privileged helper, project-level service manager, shell-profile modification, or GUI-owned process supervisor. `launchd` owns daemon process launch/relaunch; the daemon remains the sole owner of workers and schedulers. The independent notification helper retains its own singleton lock, journal, reconnect behavior, and OS permission state.

## Existing implementation facts

- `SPEC.md` proposes macOS 13+ and Apple Silicon/Intel, a per-user LaunchAgent, independent GUI and daemon login behavior, and explicit project autostart.
- `roost_ipc::state_dir()` defaults on macOS to `$HOME/Library/Application Support/Roost`. The daemon creates a mode-0700 user-owned state directory, a mode-0600 socket, checks peer UID, rejects root, and stores SQLite there.
- `roost-daemon` handles SIGTERM and SIGINT by running its bounded supervised-process shutdown path. There is no public daemon shutdown IPC method; CLI currently expects a daemon already running.
- The desktop identifier is currently `dev.roost.desktop`; the helper build defaults to `dev.roost.notifications`. The helper documentation says its bundle ID and signing requirement must remain stable to preserve notification authorization and durable journal continuity.
- Tauri bundling is disabled in `apps/desktop/src-tauri/tauri.conf.json`; the optimized development app is ad-hoc signed. No LaunchAgent installer or updater is implemented.

These facts are the starting point, not evidence that a packaged or LaunchAgent-managed installation works.

## Recommended packaging and installation model

### Personal-testing phase

1. Produce one versioned `Roost.app` containing the Tauri GUI and signed, version-matched daemon and CLI helpers. Bundle the notification helper as a nested background app in a location supported by Launch Services. Determine the exact Tauri bundle placement with a packaging spike; keep all executables inside signed bundle boundaries where practical.
2. Install per user at `~/Applications/Roost.app`, without administrator privileges. The first supported personal build uses this fixed location. The installer/service command detects relocation and asks the user to rerun installation; it does not silently rewrite paths or fall back to a second daemon.
3. Keep mutable data at the existing `$HOME/Library/Application Support/Roost` location. Preserve the current database, helper journal, socket, locks, and logs across app upgrades. Data is never removed by ordinary app uninstall; provide a separate, explicit data-removal action only after its behavior is reviewed.
4. Use a LaunchAgent plist under `~/Library/LaunchAgents`, owned by the user and mode 0600. Its `ProgramArguments` names the bundled daemon and the absolute state directory as separate argv entries. Use a small fixed environment (especially `HOME` and a documented `PATH`); do not source shell startup files or pass project data/secrets in the plist.
5. Prefer a stable app location for the first build over a copied daemon under mutable Application Support. The bundle path, versioned nested executables, and relocation recovery need a macOS spike before this choice is finalized.

No Homebrew formula, privileged `.pkg`, automatic updater, or public DMG is part of the initial personal-testing slice. After the LaunchAgent and upgrade contracts pass, choose between a signed/notarized drag-install DMG and a signed package installer. A package installer must still avoid root-owned daemon state and avoid requiring root to run Roost.

### Service ownership and commands

Add a narrow CLI service interface for install/status/start/stop/uninstall only after the service contract is reviewed. Use direct argv to `launchctl` in the current user's GUI domain, with a fixed Roost label and exact plist path. Never invoke a shell or accept arbitrary labels, domains, plist paths, or launchctl subcommands from user input.

- GUI launch is independent from daemon login launch. Closing or quitting the GUI changes no daemon, worker, scheduler, or helper intent.
- Daemon LaunchAgent installation/login launch requires explicit consent. It does not enable per-project autostart. Existing per-project autostart remains separately revisioned and opt-in.
- `status` reports loaded/unloaded, daemon connection, version, and stale/mismatched install state separately. It does not infer a healthy daemon from a loaded LaunchAgent.
- `start` must detect a manually running daemon before bootstrapping the LaunchAgent. It must not create a second instance or a `KeepAlive` restart loop when the daemon lock is held by an unmanaged process.
- `stop` and uninstall request LaunchAgent shutdown and wait for the daemon's SIGTERM cleanup. If children remain or ownership is uncertain, report that state and leave the app, plist, and data available for recovery; never kill by command name or PID alone.
- The LaunchAgent may restart the daemon after unexpected exit with bounded launchd throttling. It must not restart after a deliberate service stop. KeepAlive policy and default-at-login behavior are decisions for review and must be tested under crash loops and repeated user actions.
- Explicit GUI Quit releases GUI subscriptions only. It does not unload the LaunchAgent or stop the independent notification helper.

### Upgrade and rollback

Use an explicit, user-started upgrade for the first release; do not add silent background updates.

1. Download/build into a sibling staging location. Verify bundle structure, architecture, version, code signature, designated requirement/team identity, and nested code before stopping any service.
2. Check that the installed path and LaunchAgent plist are the expected user-owned objects, not symlinks or foreign files. Reject an unexpected owner, mode, label, or path rather than overwriting it.
3. Ask the helper to stop through its existing owned lifecycle and stop the daemon through launchd. Wait for confirmed daemon exit and verified worker/scheduler cleanup. Do not swap binaries while old supervised processes remain or process custody is uncertain.
4. Create a consistent SQLite backup after quiescing the daemon, using SQLite's backup API or a verified checkpoint procedure; do not copy only the main database while WAL may be active. Retain a bounded previous app version and backup until the new daemon passes health and migration checks.
5. Install the verified staged bundle with same-volume atomic rename. Run transactional migrations with the new daemon, then check protocol capabilities, storage integrity, helper journal continuity, and service status before declaring success.
6. On failure before schema commit, restore the previous app and restart it. If a migration or post-migration health check fails, stop the new daemon, preserve diagnostic state, restore a known-good database backup and previous app as one recovery operation, then verify daemon/process identity and receipts. Never launch an older binary against an incompatible newer schema.
7. Restart the helper with its stable bundle identity and the same private state directory. Verify singleton custody, retained journal continuity, daemon reconnect, and no duplicate notification submission.

The exact migration rollback mechanism, backup retention/space limits, and whether a previous app/database pair is retained until explicit confirmation require implementation-level failure-injection tests before release.

## Signing and identity

- Sign nested helper code before its containing app, then sign the outer app. Verify all nested executables and bundles with strict signature checks.
- Use Developer ID Application signing, hardened runtime, minimal entitlements, notarization, and stapling for public distribution. Do not treat ad-hoc signing as distribution evidence.
- Keep the helper's bundle identifier and designated requirement stable across personal builds and upgrades unless a separately reviewed migration is designed. The currently demonstrated helper identifier is `dev.roost.notifications`; changing it can reset notification authorization. The Tauri app identifier is `dev.roost.desktop`. Decide and freeze both product identifiers and the signing Team ID/requirement before distributing an installable build.
- Test URL scheme registration, notification permission, helper replacement, and Launch Services cold/warm activation with the exact signed bundle. The disposable deep-link spike and development permission evidence do not establish notarized distribution behavior.
- Never put private keys, profiles, notarization credentials, or secrets in the repository. Keep credential availability and any blocked distribution checks explicit.

## Security boundaries

- All installation and service management runs as the logged-in user. No root, network listener, privileged helper, or process-name termination.
- Keep the existing state directory and socket owner/mode/peer checks. Verify SQLite, WAL/SHM, lock, journal, log, LaunchAgent plist, and staging directory modes and symlink behavior on macOS.
- LaunchAgent values are generated from trusted canonical paths and serialized as plist values, never shell text. Validate executable identity and code signature before launch. Keep subprocess argv fixed and bounded.
- Upgrade code may replace only the known Roost app, exact LaunchAgent, and Roost-managed symlink/CLI shim after ownership and identity checks. It cannot modify projects, Composer files, environment files, or unrelated LaunchAgents.
- Preserve daemon guardian fencing, process start identity, process groups, transactional mutation receipts, portable configuration ownership, and no-mutation notification routing.

## Proposed reviewable delivery slices

1. **Installable personal-testing build:** packaging spike and bundle layout, fixed per-user location, versioned CLI/daemon/helper, LaunchAgent install/status/start/stop/uninstall, no public distribution claim. Test on the current Apple Silicon host and prove GUI/helper independence.
2. **Service and security hardening:** hostile plist/path/symlink/permissions tests, peer and label checks, duplicate/manual daemon behavior, crash throttling, exact shutdown cleanup, and concurrent CLI/GUI behavior. Add security review before enabling broad install/update flows.
3. **Upgrade and recovery:** staged replacement, signature identity checks, consistent SQLite backup, migration failure injection, rollback, version skew, helper journal and notification continuity, crash at each transition boundary.
4. **Distribution and compatibility:** select install format, Developer ID signing, hardened runtime, notarization/stapling, Apple Silicon and Intel, minimum supported macOS, OS permission continuity, sleep/wake, LaunchAgent login/restart/uninstall, and release documentation.
5. **Reliability and release acceptance:** fixed-concurrency test baseline, existing Issue #6/#7/#11 investigations, multi-day storage recycling, resource and journal peaks, queue identity churn, and required 24-hour multi-project soak. Release approval remains a human decision.

The initial personal-testing package can begin before public signing credentials are available, but its signature, notification permission, upgrade continuity, and platform claims must be labeled according to the actual identity used. It cannot close the notarized-release gate.

## Decisions requested in review

1. **Product identity:** Keep `dev.roost.desktop` and `dev.roost.notifications` for the first installable personal build, preserving the demonstrated helper authorization, or select final reverse-DNS identifiers now? Recommendation: retain current identifiers through the first supported personal installation and require a deliberate migration if product identity later changes.
2. **Install location:** Approve fixed per-user `~/Applications/Roost.app` for the personal build with explicit reinstall/repair after relocation? Recommendation: yes; no root and no system-wide `/Applications` installation initially.
3. **Daemon launch policy:** Should first install explicitly opt in to daemon LaunchAgent login startup, or should service installation and enabling at login be separate user choices? Recommendation: separate them. A user can install/manage the service without silently enabling login startup; project autostart remains separate.
4. **Unexpected daemon exit:** Approve LaunchAgent restart with bounded throttle for nonzero exit, while explicit stop unloads/disables the job? Recommendation: yes, subject to measured crash-loop behavior and the daemon's own safe recovery.
5. **CLI exposure:** Prefer a bundled `roost` command invoked from the app bundle plus an explicit user-owned shim under `~/Library/Application Support/Roost/bin`, rather than modifying shell startup files? Recommendation: yes; PATH configuration remains the user's choice.
6. **Upgrade rollback:** Approve a bounded retained previous app plus a consistent SQLite backup, with restore only after candidate shutdown and before old binary restart? Recommendation: yes; backup format and retention bound require implementation tests.
7. **Initial distribution target:** Is the first installable personal test build expected to use available Developer ID credentials, or may it use a local development signature while distribution signing/notarization remains an explicit blocker? Recommendation: test actual credential availability; use Developer ID if available, otherwise label a development-only artifact and keep notification permission continuity and public distribution unverified.
8. **macOS minimum:** Keep the proposed 13.0 minimum pending actual test matrix, or narrow support to tested versions? Recommendation: do not claim 13+ until the Intel and macOS 13 verification matrix passes.

No production code, LaunchAgent, installer, signer, updater, or acceptance-budget changes are included in this proposal. Proceed only after independent review of the contracts and owner approval for material identity, startup, rollback, and distribution decisions.

## References

- [SPEC.md](../SPEC.md)
- [AGENTS.md](../AGENTS.md)
- [Milestone 6 issue #7](https://github.com/itguy614/roost/issues/7)
- [Native notification lifecycle](native-notifications.md)
- [Milestone 4 contracts](milestone-4-contracts.md)
- [Storage ownership and migrations](storage.md)
- [IPC socket/path implementation](../crates/roost-ipc/src/endpoint.rs)
- [Desktop Tauri bundle configuration](../apps/desktop/src-tauri/tauri.conf.json)
