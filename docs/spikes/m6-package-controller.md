# Milestone 6 disposable package and service-controller spike

**Status:** Feasibility evidence only. No personal Roost installation, real daemon state, production login item, launch controller, automatic restart policy, installer, or release is authorized by this spike.

## Host and build

- Tested 2026-12-18 on arm64 macOS 26.6.2, build 25G83.
- Built the optimized Tauri app, Rust CLI and daemon, and Swift notification helper from the workspace.
- The bundle was ad-hoc signed. A valid Developer ID identity was present on the host, but it belongs to an unrelated organization and was not used for Roost.
- `scripts/spikes/build-m6-disposable-bundle.sh` reproduces the packaging, signature, path-with-spaces, CLI shim, and relocation checks. It builds into the repository's existing ignored build outputs and a disposable temporary directory. It does not bootstrap a service or contact a daemon. `KEEP_M6_SPIKE=1` preserves only its temporary package for inspection.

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

A temporary CLI wrapper with shell-quoted absolute app path invoked the bundled CLI successfully. After moving the app, the old fixed-path wrapper failed with exit 126; regenerating it against the validated relocated path succeeded. This supports the approved fixed `~/Applications/Roost.app` installation model: relocation requires explicit repair that validates and rewrites only a verified Roost shim. No shell profile or `PATH` was edited.

## State and launch descriptors

The daemon's current `roost_ipc::state_dir()` resolves `$HOME/Library/Application Support/Roost` at runtime. The persistent general plist therefore must not contain an individual user's absolute home or state path. The candidate persistent descriptor is:

- Embedded at `Contents/Library/LaunchAgents/<fixed-daemon-label>.plist`.
- `BundleProgram` set to `Contents/Helpers/roost-daemon`, an app-bundle-relative executable path.
- No `KeepAlive` in the first package/controller. Automatic relaunch remains disabled until the finite fault cutoff is implemented and proven.
- No per-user `$HOME` or state directory serialized in the signed plist. The daemon uses the launching user's `HOME` and the existing default state path.

Apple's [`launchd.plist(5)`](https://manp.gs/mac/5/launchd.plist) documents `BundleProgram` as bundle-relative and supported only for plists installed through `SMAppService`. This host's disposable ad-hoc probe did **not** establish that the service can execute this path: launchd accepted the registration but reported `OS_REASON_CODESIGNING` at spawn. A second ad-hoc harness using an absolute `Program` also failed with the same reason, so this run does not isolate a `BundleProgram` defect. The earlier service-registration spike succeeded with its separate ad-hoc harness using an absolute program path. Keep persistent signed-bundle execution unresolved until it is reproduced with an authorized Roost signing identity; do not infer a root cause from the current discrepancy.

For current-session-only start, a temporary plist was generated from the relocated, signature-verified bundle with:

- `Program`: the exact absolute path to `Contents/Helpers/roost-daemon`.
- `ProgramArguments`: `roost-daemon`, `--state-dir`, and a separate temporary state path containing spaces.
- `RunAtLoad=true`, no `KeepAlive`, and a unique `dev.roost.m6.*` test label.

`launchctl bootstrap gui/<uid> <temporary-plist>` started the actual bundled daemon. The bundled CLI, passed the same temporary `--state-dir`, returned daemon status with protocol v1 and a live PID. The path-with-spaces arguments remained separate; no shell was involved. `launchctl bootout` removed the job, the daemon exited, and the CLI could no longer reach its IPC socket. The temporary directory was outside the app bundle and was not the user's Roost state. No workers or schedulers were configured or launched.

An initial disposable path was long enough that the daemon rejected its Unix socket path with `path must be shorter than SUN_LEN`. Repeating with a short temporary parent and a state subdirectory named `State With Spaces` succeeded. This is an IPC path-length constraint, not a packaging failure; do not infer an unrestricted maximum path length.

## Service lifecycle evidence and limits

The prior [service-registration spike](m6-service-registration.md) remains the successful evidence for basic `SMAppService` state transitions on this host: registration became `enabled` and launched the test agent; booting the job out left login registration enabled; bootstrapping after confirmed job absence restored the session job; unregistering returned `notRegistered` and removed the job. It also records the initial teardown race (`Bootstrap failed: 5`) and the need to wait for observed absence before reuse.

This follow-up additionally verified the session-only descriptor against the actual packaged Roost daemon, a relocated bundle, and temporary state. It did not use Service Management registration for the actual Roost daemon.

Still unverified:

- `BundleProgram` execution with an authorized Roost Developer ID signature and exact production nested-code layout.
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
