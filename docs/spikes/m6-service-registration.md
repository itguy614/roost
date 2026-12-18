# Milestone 6 service registration spike

**Status:** Disposable development discovery only. No production service, install, or login policy is authorized by this spike.

## Host and test boundary

Tested on arm64 macOS 26.6.2 build 25G83. Created ad-hoc-signed temporary app bundles, nested test agent executables, temporary LaunchAgent property lists, and four unique `dev.roost.m6.*` labels under system temporary directories (three Service Management registrations and one session-only direct LaunchAgent). No Roost app bundle, production `dev.roost.desktop`/`dev.roost.notifications` identity, daemon state, project, worker, scheduler, or production LaunchAgent was used. The exact test jobs were booted out, `SMAppService.unregister()` returned `notRegistered`, `launchctl print` found no active job, and temporary bundle/state directories were removed.

The Service Management registration experiment necessarily wrote disposable test-label entries into the current user's system-maintained service state. After unregistering, `launchctl print-disabled gui/<uid>` showed `enabled` overrides for four test labels (`dev.roost.m6.probe.*`, `dev.roost.m6.control.*`, and `dev.roost.m6.restart.*`); none of these labels had an active job and `SMAppService.status` was `notRegistered`. The test did not clear or reinterpret these OS-maintained records. No Roost label or real login preference was changed. A separate session-only direct `launchctl` test did not call Service Management registration.

## Results

### `SMAppService` persistent login registration

- An ad-hoc-signed temporary app contained a plist at `Contents/Library/LaunchAgents/<test-label>.plist` and a test executable under `Contents/Helpers`.
- `SMAppService.agent(plistName:)` reported `notFound` before registration. `register()` returned successfully; status became `enabled`; the test agent started immediately. `launchctl print` showed a running GUI-domain job managed by `com.apple.xpc.ServiceManagement`.
- `launchctl bootout gui/<uid>/<label>` stopped and unloaded the job. The API status remained `enabled`, so it describes registration/eligibility, not current execution.
- After bootout removed the job, direct `launchctl bootstrap gui/<uid> <embedded plist>` loaded that registered service into the current GUI domain again; `launchctl print` showed it running.
- `SMAppService.unregister()` returned status `notRegistered`; after termination, `launchctl print` reported no job.

This run exercised registration, immediate launch, current-session bootout/rebootstrap, and unregistration. It did not perform logout/login or verify System Settings revocation/approval behavior.

### Session-only `launchctl`

A separate, unregistered temporary plist was bootstrapped directly into `gui/<uid>`. The agent ran and wrote a temporary PID marker. `bootout` returned success, the process exited, and subsequent `launchctl print` reported no service. No Service Management registration was performed for this label.

### Public API documentation

Apple documents `SMAppService` for LaunchAgents starting with macOS 13. `register()` bootstraps a LaunchAgent immediately and arranges subsequent-login bootstrap, subject to user approval. `status` distinguishes `notRegistered`, `enabled`, `requiresApproval`, and `notFound`; `enabled` does not establish that the service process is currently running.

- [SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice)
- [`register()`](https://developer.apple.com/documentation/servicemanagement/smappservice/register%28%29)
- [Service status](https://developer.apple.com/documentation/servicemanagement/smappservice/status-swift.enum)

## Recommendation from the measured subset

Use `SMAppService.agent` to represent explicit, persistent daemon-login intent. Use direct `launchctl bootstrap`/`bootout` only for an explicit session-only start/stop or current-session stop/start while preserving a registered login intent. Query SM registration status, exact launchd job state, and daemon IPC health as separate observations.

The current spike does not establish the full operation semantics or support matrix. Before production service management, test `requiresApproval` and revoked consent in a disposable macOS user, actual logout/login, service relocation and repair, bundle replacement, uninstall, CLI shim bundle discovery, a real daemon's stop deadline, and every login/current-session state in the proposal matrix. Do not claim macOS 13 compatibility from this single macOS 26 host.

## Limitations and next step

This was a small native API discovery run, not a product LaunchAgent, package, daemon-restart, worker-custody, notification permission, or signing-continuity test. The first exploratory attempt tried to bootstrap a just-unregistered service before launchd finished teardown and received `Bootstrap failed: 5`; the corrected sequence waited until the job was absent and then successfully bootstrapped. Implementations must wait for confirmed terminal state rather than treating an API return alone as process completion.

Return the revised packaging/service architecture for independent review. Do not register the real Roost agent, alter production login settings, replace the user's app/helper, or implement service management until the proposal is accepted.
