# Milestone 6 disposable package and service-controller spike

**Status:** Feasibility evidence only. No personal Roost installation, real daemon state, production login item, launch controller, automatic restart policy, installer, or release is authorized by this spike.

## Host and build

- Tested 2026-12-18 on arm64 macOS 26.6.2, build 25G83.
- Built the optimized Tauri app, Rust CLI and daemon, and Swift notification helper from the workspace.
- The bundle was ad-hoc signed. A valid Developer ID identity was present on the host, but it belongs to an unrelated organization and was not used for Roost.
- `scripts/spikes/build-m6-disposable-bundle.sh` reproduces the packaging, signature, path-with-metacharacters, CLI shim, and relocation checks. It removes Tauri signing/notarization credential inputs from the bundling environment, explicitly sets Tauri and `APPLE_SIGNING_IDENTITY` to ad-hoc (`-`), and fails closed unless the built app reports an ad-hoc signature with no TeamIdentifier. It also records and checks the GUI executable architecture. The script builds into the repository's existing ignored build outputs and a disposable temporary directory. It does not bootstrap a service or contact a daemon. `KEEP_M6_SPIKE=1` preserves only its temporary package for inspection.

## Verified bundle layout

The optimized disposable `Roost.app`, placed under a temporary directory and app name containing spaces, passed `codesign --verify --strict --deep` after signing nested code before the outer app.

```text
Roost.app/
  Contents/MacOS/roost-desktop
  Contents/Helpers/roost
  Contents/Helpers/roost-daemon
  Contents/Library/LoginItems/Roost Notifications.app/
    Contents/MacOS/RoostNotificationHelper
```

The GUI identifier remained `dev.roost.desktop`; the nested helper identifier was `dev.roost.notifications`. The bundled CLI and daemon executed their side-effect-free `--help` paths from a bundle path containing spaces. The package contains no database, socket, or helper journal. The app's signature remained valid after moving it to another temporary path with spaces.

A temporary CLI wrapper generated with POSIX single-argument quoting (`shlex.quote`) invoked the bundled CLI successfully when both the shim and app paths contained spaces, `$`, backticks, double quotes, backslashes and apostrophes. No `eval` is used. After moving the app, the old fixed-path wrapper failed with exit 126; regenerating it against the validated relocated path succeeded. This supports the approved fixed `~/Applications/Roost.app` installation model: relocation requires explicit repair that validates and rewrites only a verified Roost shim. No shell profile or `PATH` was edited.

## State and launch descriptors

The daemon's current `roost_ipc::state_dir()` resolves `$HOME/Library/Application Support/Roost` at runtime. The persistent general plist therefore must not contain an individual user's absolute home or state path. The candidate persistent descriptor is:

- Embedded at `Contents/Library/LaunchAgents/<fixed-daemon-label>.plist`.
- `BundleProgram` set to `Contents/Helpers/roost-daemon`, an app-bundle-relative executable path.
- No `KeepAlive` in the first package/controller. Automatic relaunch remains disabled until the finite fault cutoff is implemented and proven.
- No per-user `$HOME` or state directory serialized in the signed plist. The daemon uses the launching user's `HOME` and the existing default state path.

Apple's [`launchd.plist(5)`](https://manp.gs/mac/5/launchd.plist) documents `BundleProgram` as bundle-relative and supported only for plists installed through `SMAppService`. The initial actual-daemon attempt used `ProgramArguments` without an argv[0] element, so the daemon parsed the state path as an unsupported argument and exited 1. This was a harness invocation defect, not a demonstrated signing failure. The corrected follow-up below establishes execution through the embedded bundle-relative path under local ad-hoc signing on this host.

For current-session-only start, a temporary plist was generated from the relocated, signature-verified bundle with:

- `Program`: the exact absolute path to `Contents/Helpers/roost-daemon`.
- `ProgramArguments`: `roost-daemon`, `--state-dir`, and a separate temporary state path containing spaces.
- `RunAtLoad=true`, no `KeepAlive`, and a unique `dev.roost.m6.*` test label.

`launchctl bootstrap gui/<uid> <temporary-plist>` started the actual bundled daemon. The bundled CLI, passed the same temporary `--state-dir`, returned daemon status with protocol v1 and a live PID. The path-with-spaces arguments remained separate; no shell was involved. `launchctl bootout` removed the job, the daemon exited, and the CLI could no longer reach its IPC socket. The temporary directory was outside the app bundle and was not the user's Roost state. No workers or schedulers were configured or launched.

An initial disposable path was long enough that the daemon rejected its Unix socket path with `path must be shorter than SUN_LEN`. Repeating with a short temporary parent and a state subdirectory named `State With Spaces` succeeded. This is an IPC path-length constraint, not a packaging failure; do not infer an unrestricted maximum path length.

## Service lifecycle evidence and limits

### Controlled ad-hoc `SMAppService` follow-up — 2026-12-18

The initial review requested a controlled comparison of the earlier successful and later failing Service Management harnesses. `scripts/spikes/compare-m6-smappservice-harnesses.sh` now uses one disposable host app identity, one bundle layout, one ad-hoc signing mode, one executable byte sequence, one service label, one argv, one host, and the same `SMAppService.agent` API for sequential trials. Only the launch plist's executable declaration changes: absolute `Program` versus bundle-relative `BundleProgram` (and the resulting outer bundle seal). Both registered as enabled, ran once, appeared active in `launchctl print`, and were cleanly unregistered with the job absent. This comparison does not require a Developer ID identity and does not bypass denied or unavailable consent.

The corrected `scripts/spikes/test-m6-bundled-daemon-smappservice.sh` then copied the optimized app into a disposable temporary location, changed only the cloned host bundle identity to a unique `dev.roost.m6.*` identifier, and used an embedded `BundleProgram=Contents/Helpers/roost-daemon` LaunchAgent with no `KeepAlive`. It passed a separate temporary state directory containing spaces. On arm64 macOS 26.6.2 (25G83), `SMAppService.register()` returned and status became enabled; launchd reported the expected bundle-relative program running, and the bundled CLI returned protocol v1 status with a live daemon PID. `unregister()` returned, status became not registered, the launchd job disappeared, and the temporary daemon IPC endpoint became unavailable. The service was ad-hoc signed. No production identifier, app, daemon state, worker, scheduler or real login preference was touched.

The failed first actual-daemon attempt is retained as diagnostic evidence: `launchctl print` showed the expected `BundleProgram`, `runs = 1`, `last exit code = 1`, and an exited job. Inspection of `roost-daemon` argument parsing found that `ProgramArguments[0]` is argv[0]; the harness omitted it. Adding `Contents/Helpers/roost-daemon` as argv[0] while keeping `--state-dir` and its value as separate arguments made the next controlled run pass. The scripts keep bounded deadlines and do not bootstrap around an unsuccessful or ambiguous `SMAppService` result.

### Hardened disposable harness verification — 2026-12-19

The comparison and actual-daemon scripts now delegate operations to `m6-smappservice-harness.py`; the Swift helper performs only one `SMAppService` register, unregister or status call and returns a final JSON result. The Python supervisor drains both output streams and bounds each child invocation including termination/reap time. Phase deadlines reserve time for cleanup; the outer cleanup bound is approximate because sequential cleanup checks each have their own capped deadline, so this is not a strict total wall-clock guarantee. INT and TERM are routed through one cleanup path. A timed-out controller process group is stopped and reaped before another controller can run. If reaping or service/process state is uncertain, the harness retains its app, state and logs and prints the exact unique label plus manual cleanup guidance; it does not delete state while a daemon may still be alive. It never clears launchd's OS-maintained overrides.

The final comparison run exercised a synthetic `requiresApproval` response without calling Service Management, a stalled child that was timed out and reaped, and a deliberately delivered SIGTERM after a disposable probe process was observed. Signal cleanup unregistered that exact test label, reported `notRegistered`, confirmed launchd job absence and confirmed the captured PID was stopped. It then completed normal absolute-`Program` and bundle-relative-`BundleProgram` trials. Each trial required a successful register result and enabled status, exact program and running job, marker PID equal to the launchd PID, successful unregister, final `notRegistered`, job absence and stopped PID. Both variants passed. The `requiresApproval` case is a fixture test of fail-closed result handling, not evidence of a real denied-consent transition.

PID inspection distinguishes a captured process start-time identity, confirmed absence, and unknown/error. Command text is retained for diagnostics but does not turn an `exec` in the same process into a false stop. A failed `ps` call is not treated as absence: a separate non-signaling `kill(pid, 0)` check must report `ESRCH` before absence is confirmed. Permission or other inspection errors remain unknown and prevent cleanup/deletion. Focused standard-library unit tests cover this classification and PID-reuse behavior.

Before any Service Management call or recursive removal, the Python entry point validates the exact `dev.roost.m6.<kind>.<uuid>` label, matching plist name, expected bundle-relative paths, wrapper-owned temporary-root names/parents, and a per-root marker written by the wrapper. It rejects symlinked roots/children and paths outside those roots. Ten standard-library tests cover process inspection failures, confirmed ESRCH, PID reuse, production labels, unowned roots, symlink escape, refusal to delete an unowned directory, valid wrapper paths, and refusing another controller while an earlier process group is unreaped. These checks are accidental-target safeguards for the disposable harness, not a security boundary against a malicious local user.

The actual-daemon run passed the same registration and cleanup checks. It verified the launchd PID against the bundled CLI JSON (`protocol_version: 1` and the same daemon PID), then verified successful unregister, final `notRegistered`, exact job absence, daemon process exit and the expected IPC endpoint refusal. The service used a unique temporary label and isolated state path; no workers or schedulers were started.

**Harness scope:** the actual-daemon script copies the optimized app to a temporary directory, changes the clone's host bundle identifier to a unique test identifier, replaces the cloned `Contents/MacOS/roost-desktop` executable with the Swift Service Management controller, and adds a temporary embedded plist with an explicit `--state-dir` argument. It exercises `SMAppService` launching the bundled daemon and its CLI against isolated state. It does **not** exercise the production GUI, the production host bundle identity, or runtime resolution of the daemon's default state path. The results remain disposable feasibility evidence only.

Unregistering these disposable labels may leave OS-maintained enabled overrides visible through `launchctl print-disabled`; the spike intentionally does not clear them. No active test job remains. The result proves only this ad-hoc development configuration on this host; it does not prove consent/revocation transitions, login after logout, Developer ID signing, distribution, or support on Intel/macOS 13.

The prior [service-registration spike](m6-service-registration.md) remains the successful evidence for basic `SMAppService` state transitions on this host: registration became `enabled` and launched the test agent; booting the job out left login registration enabled; bootstrapping after confirmed job absence restored the session job; unregistering returned `notRegistered` and removed the job. It also records the initial teardown race (`Bootstrap failed: 5`) and the need to wait for observed absence before reuse.

This follow-up additionally verified both the session-only descriptor and `SMAppService` registration for the actual packaged Roost daemon, a relocated/cloned bundle, and temporary state. It does not authorize or verify mutations to the user's real installation or login preferences.

Still unverified:

- `BundleProgram` execution with Developer ID signing and the final distribution nested-code layout.
- Enabling login while a session-only instance is already active.
- `requiresApproval`, System Settings revocation/restoration, denied/ambiguous approval, disabled System Settings, and logout/login.
- Stop-now while preserving a registered next-login intent, and disable/uninstall while process teardown is still in progress, against the production controller.
- Native GUI close/quit, helper lifecycle, sleep/wake, macOS 13, and Intel.
- A finite crash-loop ledger/fault mode. No automatic relaunch was configured or tested.

Never bootstrap around `requiresApproval`, revocation, denied consent, or ambiguous registration. Keep persistent login intent, current job execution, exact process identity, and daemon IPC health as separate status observations. No tested `SMAppService.enabled` result alone proves the process is running; no live process alone proves login is registered.

The successful disposable `SMAppService` experiments created only `dev.roost.m6.*` test labels. Unregistering may leave OS-maintained enabled overrides in `launchctl print-disabled`; the spike did not clear them. No Roost service label or real login preference was changed.

## Recovery decision

Keep launchd `KeepAlive` and all automatic relaunch disabled in the first package/controller until the five-unverified-start/ten-minute budget, five-continuous-healthy-minute reset, persistent fault-until-explicit-repair behavior, and corrupt/unwritable-ledger failure modes are implemented and proven. Launchd throttling alone is insufficient. If the daemon cannot reach its ledger (for example, loader or signature failure), surface an external repair path; do not claim the finite in-process cutoff covers it. The daemon remains the only worker/scheduler supervisor.

The next production mutation slice is **not ready to enter** from this spike. Before any real user-state or login-setting mutation, return for review with an authorized signing identity and successful embedded `BundleProgram` execution, the exact consent/state transition matrix, bounded teardown verification, and the approved path ownership/race and service custody design. Continue testing only with disposable app bundles, temporary state, and unique `dev.roost.m6.*` labels until then.

## Reproduction

Run on macOS from the repository root:

```sh
scripts/spikes/build-m6-disposable-bundle.sh
```

The session-only daemon bootstrap evidence above was a separate disposable manual run. It deliberately is not part of the default script so running the packaging check cannot load a service or change Service Management state.
