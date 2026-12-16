# Roost desktop development

The desktop shell uses the existing private Roost socket and IPC v1. Its window shows live project registration and observed worker and scheduler counts. Project operations use the same daemon methods as the CLI. The standalone daemon and notification helper have their own lifetimes. Closing the window hides it. Opening Roost again shows the window and refreshes its data. Quit Roost exits the UI.

## Native menu bar

The monochrome Roost status item opens a native macOS menu. Opening it requests one bounded, single-flight snapshot covering the full registered project list, worker and scheduler summaries, and notification-helper status. A timeout or missing capability is shown as stale, unavailable, or unknown; missing observations are never rendered as zero. The menu does not periodically read project summaries while closed and does not start additional queue probes.

The tray and visible Diagnostics views share the desktop's single event-feed coordinator and applied cursor. The tray keeps its global event interest while the window is hidden or minimized; window-only logs and metrics interests are released by native visibility handling. On older daemons without `event.subscribe`, a bounded `event.history` scan establishes a latest baseline before cursor polling. This attention state is separate from the Alerts page's retained history. Project entries navigate by UUID only. They do not start, stop, restart, or reconfigure services. `Quit Roost` releases desktop feed interests and exits only the GUI; the daemon, supervised services, and standalone notification helper remain independent.

## Build and verify

Use macOS, Command Line Tools, Rust and Node. Development was verified with Rust 1.96, Node 24.22 and npm 11.19 on Apple Silicon macOS 26.6.2. The npm and desktop Cargo lockfiles are independent of the standalone Rust lockfile. [Tauri desktop prerequisites](https://v2.tauri.app/start/prerequisites/)

Run the checks from the repository root.

```sh
cargo build --workspace --locked
npm --prefix apps/desktop ci
npm --prefix apps/desktop run typecheck
npm --prefix apps/desktop run lint
npm --prefix apps/desktop test
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets --locked -- -D warnings
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked
```

Start the daemon separately with `target/debug/roost-daemon`. In a second terminal run `cd apps/desktop && npm run tauri -- dev`. Vite needs loopback port 1420. Build a production-asset app bundle for local screenshot review.

```sh
(cd apps/desktop && npm run tauri -- build --bundles app --config '{"bundle":{"active":true}}')
APP="$PWD/apps/desktop/src-tauri/target/release/bundle/macos/Roost.app"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
```

The signature is for this local test app. Distribution and system service installation are Milestone 6 gates.

## Clean UI and the Roost theme

Roost uses the published `@itguy614/clean-ui` npm package. The Vue entry point registers `createCleanUI()` and imports `@itguy614/clean-ui/styles`. Import named components and composables from the package root. Prefer the library's public props and slots, and use its sidebar, tables, pagination and feedback components before building a custom control. Use native behaviors for macOS window and application actions. [Clean UI documentation](https://itguy614.github.io/clean-ui/)

The Roost theme lives in [`src/theme/roost.css`](src/theme/roost.css). The document applies `cui-theme-roost` so both regular and teleported components inherit the Roost tokens. `restoreColorMode()` follows system appearance by default and maintains the library's `dark` class. A future appearance setting can use the public `useColorMode().setMode()` for Light, Dark, or System and synchronize native window appearance through the desktop layer. Keep Roost-specific tokens and interaction styling here, with [approved UI v3](../../docs/ui/README.md) as the design reference.

When a reusable component is missing, check the public documentation and existing Clean UI issues. Propose a focused issue upstream with the use case, expected semantics, keyboard and assistive-technology behavior, and a minimal example. Keep any Roost-specific composition local. [Clean UI issues](https://github.com/itguy614/clean-ui/issues)

### Development showcase

Run `npm --prefix apps/desktop run dev` and open `http://127.0.0.1:1420/?showcase` to inspect the live themed components. The showcase uses example data and can run without a daemon. The normal production build excludes it. For a native development-only review bundle, use the explicit showcase build mode.

```sh
cd apps/desktop
npm run tauri -- build --bundles app --config \
  '{"bundle":{"active":true},"build":{"beforeBuildCommand":"npm run build -- --mode showcase"}}'
APP="$PWD/src-tauri/target/release/bundle/macos/Roost.app"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
open -n -a "$APP" --env ROOST_DESKTOP_APPEARANCE=light
```

Quit the showcase, then repeat the launch with `ROOST_DESKTOP_APPEARANCE=dark`. Rebuild with the regular build command to restore the dashboard bundle at that output location.

## Disposable smoke test

In one terminal from the repository root, start a daemon with its own state. Keep the printed state path for the second terminal.

```sh
TEST_DIR=$(mktemp -d /private/tmp/roost-ui.XXXXXX)
printf '%s\n' "$TEST_DIR"
target/debug/roost-daemon --state-dir "$TEST_DIR/state"
```

In the second terminal, from the repository root, set `TEST_DIR` to that same path. Open the app on that state and confirm the empty dashboard. Register two disposable projects through CLI and confirm their rows appear in the GUI. Each fixture has an `artisan` file for registration. The fixture file does not run Laravel jobs.

```sh
APP="$PWD/apps/desktop/src-tauri/target/release/bundle/macos/Roost.app"
open -n -a "$APP" --env "ROOST_DESKTOP_STATE_DIR=$TEST_DIR/state" \
  --env ROOST_DESKTOP_APPEARANCE=light
mkdir "$TEST_DIR/Dispatch" "$TEST_DIR/Workshop"
touch "$TEST_DIR/Dispatch/artisan" "$TEST_DIR/Workshop/artisan"
target/debug/roost --state-dir "$TEST_DIR/state" project add "$TEST_DIR/Dispatch"
target/debug/roost --state-dir "$TEST_DIR/state" project add "$TEST_DIR/Workshop"
```

To exercise running counts, use the Dispatch UUID from the first registration as `PROJECT`. Build the repository's test worker to act as an executable PHP fixture, then start two worker instances and a scheduler from the CLI.

```sh
rustc --edition=2024 crates/roost-daemon/tests/fixtures/queue_worker.rs -o "$TEST_DIR/php"
printf graceful > "$TEST_DIR/Dispatch/artisan"
target/debug/roost --state-dir "$TEST_DIR/state" worker profile create "$PROJECT" Default database \
  --options-json '{"queues":["critical","default"],"instances":2,"graceful_stop_seconds":1}'
target/debug/roost --state-dir "$TEST_DIR/state" scheduler configure "$PROJECT"
target/debug/roost --state-dir "$TEST_DIR/state" project start "$PROJECT" "$TEST_DIR/php"
target/debug/roost --state-dir "$TEST_DIR/state" scheduler start "$PROJECT" "$TEST_DIR/php"
```

Confirm the dashboard reaches 2 / 2 workers and 1 / 1 scheduler for Dispatch. Check the sidebar and table, select a project with the keyboard, then close the window and reopen it from the Dock. Quit the app before repeating with `ROOST_DESKTOP_APPEARANCE=dark`. Omit the appearance override to follow System Settings. For a fresh offline window point the test app at `"$TEST_DIR/absent"`. To verify disconnect recovery, stop the original test daemon with Control-C while the GUI is connected, confirm the last read is labeled as a previous snapshot, then start the daemon against the same private directory and wait for reconnection.

A dashboard read negotiates IPC on one connection and reads the bounded project directory. The sidebar uses that full directory, independently of the eight-row dashboard page. A selected project is addressed by UUID and can add one summary read if it is outside the page. A three-second deadline covers the entire snapshot. Visible refreshes run every five seconds after completion, with single-flight coalescing and a two- to fifteen-second retry backoff. Hidden or unmounted views stop scheduling reads. Reopening labels cached data stale until the first successful read and displays the timestamp of the last successful update. Results from obsolete window, page or project scopes are discarded. Unsupported or failed observations appear as such in the table. Below or above desired counts describe a discrepancy. Recovery blocked is reserved for an unresolved count reported by the daemon. Daemon mutations, service management, and the shared streaming coordinator are handled in the planned later slices.

## Project operations

Open **Add project** to select a directory through the native macOS picker. The daemon validates the Laravel directory and returns the project UUID. The project view supports worker profile creation with ordered queue names, independent worker and scheduler intents, project autostart, watch status and revisioned watch enable/disable, and registration removal with confirmation.

In **Workers**, open **New profile…** and select **Discover queue connections** for a deliberate read of Laravel configuration. The dialog also accepts a manually entered connection name. The view follows the daemon's connection snapshot, including watcher invalidation. Static queue-name suggestions are incomplete and never create a profile. The configured PHP provider is used by default. The launch action menu offers a one-operation System PHP override. Rust keeps the resolved PHP path for up to 60 seconds, checks the executable’s file identity before submission, and binds the launch ticket to the project UUID, daemon instance, and saved configuration revisions. Horizon requires explicit confirmation. Known cleanup blocks disable launches, and the daemon revalidates ownership and process identity.

The desktop keeps intent acknowledgement separate from observed process state. After an uncertain reply, **Check receipt** looks up the exact original method, payload, and operation UUID without resubmitting. The app retains one unresolved request in memory while it runs. **Return to current status** discards the local request and refreshes, including when the daemon is offline. A missing receipt or quitting also takes the desktop back to live state reconciliation. Inspect the current project and its lifecycle before deciding whether a new action is needed. The desktop never issues a replacement mutation on behalf of an uncertain request. Quitting discards the unresolved request and the next launch reads daemon state. The daemon and its workers keep running.

Use **Watch project files** and **Daemon autostart** in **Settings**. Scheduler configuration is summarized there. In **Overview**, use **Start scheduler** and **Stop scheduler** next to scheduler status. Starting an unconfigured scheduler first creates its default settings, then resolves PHP and submits Start as a separate operation. If the CLI already configured it or the setup reply is uncertain, the desktop refreshes or offers receipt recovery before another deliberate start. If setup succeeds and launch fails, the settings are saved for the next attempt. Watch changes, autostart and removal compare against the last displayed project revision. The desktop keeps configuration edits restricted to locally managed projects and leaves the daemon in charge of validation, confirmation of process ownership, and cleanup.

Successful and informational operation messages appear as auto-dismissing toasts. Toasts pause while hovered or focused. Warnings and receipt recovery controls stay in the page.

### Guided project setup

On the Dashboard, choose **Add project** and select the Laravel application folder in the native picker. A nested monorepo folder is supported. A duplicate offers to open the existing registration. If the folder contains a valid `.roost.json`, choose explicitly between using the file and setting up locally.

**Run discovery** explicitly authorizes Laravel bootstrap for the selected folder and PHP provider. **Continue manually** skips it. Roost shows the configured default queue separately from the default connection. A worker saved with **Connection default** follows Laravel's queue setting at launch. Local scheduler and watching defaults are off, and setup can save a project without configuring any services.

**Finish** applies the reviewed setup atomically. The completion screen shows what was saved. **Start services** is a separate action using the current service eligibility and fenced runtime preparation. Worker and scheduler starts have separate results. If Horizon approval is required and you only want the scheduler, uncheck **Queue workers**. An earlier PHP discovery failure is advisory. Start resolves the saved PHP runtime again and reports any current failure. Open **Overview** to see observed process state after a start.

If Finish or Start is unconfirmed, **Check receipt** looks up the original submission. A missing receipt leaves the outcome uncertain. The wizard lets you check the current registration or service status and offers a deliberate route back to those observations. Check the original receipt before leaving the wizard if you need exact recovery. Another mutation can replace the original request in memory and make wizard receipt lookup unavailable. Quitting Roost returns to live reconciliation on the next launch. Cancel before Finish leaves the project and daemon configuration untouched.

For a native smoke test, use an isolated daemon state directory and a disposable Laravel root with a space in its path. Cancel the folder picker first and verify `roost project list` is unchanged. Try a non-Laravel folder, then run local setup with discovery and verify `roost project list`, `roost process list ID` and `roost scheduler status ID` after Finish. Reopen Add project on the same root to verify the duplicate flow. Use a second fixture with a valid portable file to check the ownership choice and review. At 720 × 460 pt, scroll to the last review row while keeping Finish visible. Check Escape, focus return, step heading focus, and both appearances. [Setup and IPC contract](../../docs/guided-onboarding-proposal.md)

Run the real-daemon bridge fixture from the repository root after the standalone workspace build.

```sh
SMOKE_DIR=$(mktemp -d /private/tmp/roost-desktop-ops.XXXXXX)
rustc --edition=2024 crates/roost-daemon/tests/fixtures/queue_worker.rs -o "$SMOKE_DIR/php"
ROOST_SMOKE_WORKER="$SMOKE_DIR/php" ROOST_SMOKE_DAEMON="$PWD/target/debug/roost-daemon" \
  cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked \
  real_daemon -- --ignored
```

### Saved project and PHP settings

Open a project's **Settings** to change its display name. The registered root is shown for reference. Use **Save Changes** or **Cancel** for the identity and PHP draft. An external configuration revision leaves the draft visible and disables Save until you choose **Discard draft and reload**. File-owned projects display saved settings as read-only.

Select Laravel Herd or System PHP. Enable **Use a specific PHP executable** to save an absolute path that takes priority over the provider. Stop workers and the scheduler in **Overview** and wait for cleanup before changing saved PHP. Saving leaves both services in their current state. One-shot System PHP launch actions remain in the launch menus.

**Check PHP** runs the selected executable with `-n` to verify that it responds and report its PHP version. It bypasses normal PHP configuration and leaves Laravel readiness unchecked. **Runtime details** shows the resolved executable. **PHP Info** runs the executable with `-i` under its normal CLI configuration and shows selected fields in a scrollable dialog. Neither action starts a service or changes the saved settings. An unavailable selection can still be saved, so it can be repaired later. Choose a trusted PHP executable. If a save reply is uncertain, use **Check receipt** or reconcile against current daemon observations.

Portable configuration, relocation and guided onboarding remain separate work.

## Worker profile management

Project detail has **Overview**, **Workers**, and **Settings** tabs. **Overview** leads with observed running workers and saved desired capacity, followed by worker intent and aggregate activity. Scheduler and file-watching status use compact rows. **Workers** shows each profile's saved capacity and its observed processes. Stopped, dormant, scaled-to-zero, disabled, failed, draining, and recovery-blocked states have different meanings. Use **Settings** to change file watching and daemon autostart.

- **Edit** saves one profile’s settings at the displayed revision. **Save Changes** keeps current processes running and uses saved settings on future launches. **Save and Restart Workers** gracefully replaces the edited profile’s existing workers when supervision is active. A disabled profile offers **Save and Stop Workers** instead. The scheduler and other profiles keep running. Instance count is edited separately. Older daemons require stopped workers for edits.
- **Scale** takes a count from 0 to 16 and sends one revision-checked request when you select **Apply scale**. An unchanged count cannot be submitted. The daemon checks global capacity and changes only the slots needed for the requested count. Zero drains a profile while preserving project intent and other profiles.
- With an active runtime, the daemon applies capacity through supervision. For stopped or dormant workers, capacity is saved for the next explicit Start. A retired slot must finish cleanup before it can be reused. If startup recovery failed, restore PHP and explicitly start workers, or stop workers before saving capacity for the next Start. Profile scaling never performs those lifecycle actions for you.
- File-owned profiles show saved capacity and observations with read-only actions. Close and reopen any draft that becomes stale. After an uncertain result, **Check receipt** looks up the original operation and the dashboard refreshes current observations. Each edit or scale has its own receipt.

The selected project read uses the negotiated `worker.project.status` capability in place of `process.list`. It returns the runtime phase and existing slots on one call. With an older daemon the desktop still displays available process observations and asks for a daemon update if the scale method exists without the required status capability. An observed change between live scaling and a saved change for the next Start requires reopening the scale dialog. Lifecycle state can still change after the last snapshot. The daemon applies the request against current state and validates the revision and cleanup. [Worker IPC contracts](../../docs/ipc-v1.md)

Use the visible action menu in a table row or right-click a project or group in the sidebar or tables for its restart action. Group restart opens the usual review of the full membership. Project restart uses the existing worker restart flow. Right-click a profile row in **Workers** and choose **Restart profile…** to replace only that profile's workers using its saved settings. To restart one worker, expand **Instances**, right-click the instance, and confirm. Focused targets also support the context-menu key or Shift+F10. Profile and instance restarts require their corresponding daemon capabilities.

For a local smoke, use the disposable fixture in **Build and verify**. Add a second project or run the steps with a single profile. With the scheduler and workers running, edit the profile on **Workers**. Try saving once and then saving with a restart. Compare the worker and scheduler identities for both operations. Scale from one to two and back to one, and use `roost process list PROJECT_ID` to compare the retained slot's identity. Scale to zero, wait for retirement, then scale back to one without starting the project again. Open a scale dialog and use the CLI to change capacity at the current revision to verify that the stale dialog cannot submit. The real-daemon bridge test covers the server-side stale-revision rejection and committed-reply loss through an actual Unix socket.

### Native and resource evidence

The ad-hoc-signed app on Apple Silicon macOS 26.6.2 used the production UI against a real daemon and two disposable Laravel 13.43.0 projects with Herd. A native WebView driver exercised the controls, and independent IPC reads checked the scheduler PID, retained worker UUIDs and PIDs, and the new worker identity after regrowth. One socket relay dropped the successful scale reply after the daemon committed. **Check receipt** recovered it and the relay observed one scale submission. Separate supervised fixtures covered dormant saves, a terminal recovery failure and explicit Start after PHP restoration, an active draining-slot conflict, and file-owned settings.

The short matched resource check ran two workers and one scheduler with optional queue probes disabled. Each phase lasted 20.19–20.20 seconds. The Group view issued five `group.get` calls with the enabled-service eligibility path. The first connected dashboard appeared in 0.526 seconds. CPU is percent of one logical core and RSS is peak summed MiB for each process group. The native driver and local relay were present for the GUI measurements. WebKit RSS is attributed using the process IDs created at GUI launch.

| Process scope | GUI absent CPU / RSS | Workers view CPU / RSS | Group view CPU / RSS |
| --- | ---: | ---: | ---: |
| Daemon | 1.139% / 12.53 MiB | 1.288% / 12.53 MiB | 1.139% / 12.62 MiB |
| Daemon tree including guardians and PHP | 1.733% / 190.38 MiB | 1.832% / 190.00 MiB | 1.683% / 190.12 MiB |
| Notification helper | 0.149% / 32.42 MiB | 0.099% / 32.23 MiB | 0.099% / 32.23 MiB |
| Desktop host | — | 0.693% / 114.53 MiB | 0.644% / 114.36 MiB |
| WebKit processes started with the app | — | 0.644% / 127.58 MiB | 0.594% / 129.22 MiB |
| Local daemon status IPC p95 | 1.124 ms | 0.825 ms | 0.946 ms |

The production JavaScript bundle is 636.46 kB minified and 200.74 kB gzipped after the review fixes, up from 635.51 kB minified. Vite's warning remains. Evaluate feature-level lazy loading before adding the Milestone 5.3 logs and metrics dependencies. Manual VoiceOver, full backend load, and Milestone 6 platform and reliability checks remain open.

## Group operations

Open **Groups** to create a group, or select an existing group from the sidebar. Add registered projects from the membership selector. The group table shows worker and scheduler intent separately from observed counts. The table requests observations for up to eight visible members per refresh. Use the project links to inspect individual workers, schedulers, and watch status. Shared paths and targets configured through the CLI are visible in the desktop group. Renaming preserves those settings. Use the CLI to edit shared watch rules or mappings. [Group CLI and watch setup](../../docs/project-groups.md)

**Start group**, **Restart group**, and **Stop group** confirm the group name and full reviewed membership. Expand **Horizon permissions for this launch** to opt in specific members before reviewing the action. Permissions apply only to that request. The bridge always sends the reviewed group revision. Start and restart support up to 32 members. The bridge resolves each member’s configured PHP provider sequentially within a 35-second batch, checks executable identity and the 60-second ticket, and sends a daemon and configuration fence for each prepared launch. The bridge uses the same IPC connection for preparation and submission. Provider failures can omit just the affected member. A daemon connection, permission, compatibility, or fence consistency error ends preparation for the whole group. The desktop shows which members were prepared, failed, or skipped, and whether it sent a launch. It sends no launch if no member can be prepared. An older daemon that rejects the guarded request requires an upgrade.

Start is offered for stopped enabled services. With older daemons that omit enablement, the group view labels launch eligibility unknown and lets the daemon validate it. Stop stays available for nonempty groups regardless of membership pagination, intent, or current observations so unresolved cleanup can still be requested.

Group results show accepted, unchanged, and failed members. Acceptance records intent. Use the table to observe completion. Partial outcomes and conflicts refresh current group state, and failed members require another deliberate action. If a reply is uncertain, **Check receipt** uses the original UUID and exact payload in a read-only lookup. A missing receipt still leaves the original outcome uncertain. Compare current membership, intent and observed workers before making another request.

For a local smoke, register two disposable Laravel apps with one worker profile each, and configure a scheduler on one. Create a group in the desktop and add both projects. Confirm Start, wait for both workers and the scheduler to appear running, then confirm Restart and compare process identities through the CLI. Confirm Stop and wait for observed cleanup. To exercise a conflict, open a lifecycle confirmation and change membership through the CLI before accepting.

### Group operations evidence

The optimized macOS 26.6.2 Apple Silicon bundle was ad-hoc signed and signature-checked. A local WebView driver clicked the native dashboard’s production controls for two disposable Laravel 13.43.0 apps. Independent IPC reads confirmed two Herd queue workers and one scheduler after group Start, new process identities after Restart, and cleanup after Stop. A real older v1 daemon refused the guarded Start. The desktop displayed the upgrade requirement and no processes started. A separate native run used a daemon without Herd to verify that the desktop reported preparation failures for both members and indicated that no launch was submitted. Quitting the UI left the workers, scheduler, and standalone helper running. The Rust bridge tests recover a real group Stop receipt after a reply was dropped following commit and the daemon restarted.

The short cumulative check used the same running workload for 20.36 seconds with the GUI absent and 20.37 seconds with the Group view open. Queue probes were disabled. The Group view was first captured 0.866 seconds after launch (0.822 seconds in the earlier trial). CPU is percent of one logical core, and RSS is peak summed MiB for each row.

| Process scope | GUI absent CPU / RSS | Group view CPU / RSS |
| --- | ---: | ---: |
| Daemon | 1.179% / 11.03 MiB | 1.178% / 12.00 MiB |
| Daemon tree including guardians and PHP | 1.817% / 189.11 MiB | 1.620% / 189.66 MiB |
| Notification helper | 0.147% / 32.59 MiB | 0.049% / 30.22 MiB |
| Desktop host | — | 0.098% / 102.84 MiB |
| WebKit processes started with the app | — | 0.736% / 118.70 MiB |
| Local daemon status IPC p95 | 0.957 ms | 1.047 ms |

This measures the two-project group workload with the existing backend services active. Full-capacity queue polling and the longer platform and reliability acceptance runs remain separate release checks.

### Project operations evidence

A macOS 26.6.2 smoke used two disposable Laravel 13.43.0 projects with Laravel Herd and empty SQLite queues. A local WebView test driver clicked the production project controls. The GUI discovered the database and sync connections, launched a real queue worker and scheduler, and left the other project stopped. Independent IPC reads confirmed both observed running states. The native picker was opened and cancelled against an isolated daemon. An in-process driver invoked the AppKit Cancel action, and a local IPC relay observed zero registration requests. Accepted-folder cases use the interactive procedure below. The real-daemon Rust fixtures verify registration validation and replay, scheduler and worker independence, worker PID replacement, concurrent scheduler creation, stale revision handling, recovery after a lost reply, and prepared launch rejection after configuration change or daemon restart.

For an interactive native picker smoke, use a disposable state directory and the signed local bundle from the setup commands above.

```sh
PICKER_ROOT=$(mktemp -d /private/tmp/roost-picker.XXXXXX)
mkdir "$PICKER_ROOT/Dispatch" "$PICKER_ROOT/Invalid Folder" "$PICKER_ROOT/Project With Spaces"
touch "$PICKER_ROOT/Dispatch/artisan" "$PICKER_ROOT/Project With Spaces/artisan"
target/debug/roost-daemon --state-dir "$PICKER_ROOT/state" &
PICKER_DAEMON=$!
ROOST_DESKTOP_STATE_DIR="$PICKER_ROOT/state" "$APP/Contents/MacOS/roost-desktop" &
```

Open **Add project** and cancel once. The list should stay empty. Then use **Add project** and `Command–Shift–G` to navigate to each test folder under `PICKER_ROOT`. Choose **Dispatch**, **Invalid Folder**, **Dispatch** again, and **Project With Spaces** in that order. Return to **Dashboard** after the successful registration. Expect acceptance, Laravel validation failure, a duplicate conflict, and acceptance with the complete spaced path. Check that `target/debug/roost --state-dir "$PICKER_ROOT/state" project list` reports only the two expected registrations. Quit the test GUI and stop the disposable daemon with `kill -TERM "$PICKER_DAEMON"`.

The optimized resource smoke sampled 15.3 seconds per phase with one Laravel worker, one scheduler and the separately running notification helper. Queue measurement probes were disabled. CPU is percent of one logical core and RSS is peak summed MiB per group.

| Group | GUI absent CPU / RSS | Dashboard open CPU / RSS |
| --- | ---: | ---: |
| Daemon and descendants | 1.437% / 129.41 MiB | 1.568% / 129.17 MiB |
| Notification helper | 0.131% / 32.47 MiB | 0.065% / 32.20 MiB |
| Desktop host | — | 0.131% / 105.94 MiB |
| Three WebKit processes started with GUI | — | 0.849% / 112.14 MiB |
| Daemon status IPC p95 | 1.05 ms | 0.98 ms |

The backend memory column includes both PHP processes. The measurements cover this fixture workload. The regular build emitted approximately 605 kB of minified JavaScript (193 kB gzip), and Vite still reports its chunk warning. Full workload, platform and accessibility acceptance gates remain open.

## Initial desktop shell evidence

The optimized local bundle displayed the populated dashboard and offline state in both appearances. A private-socket fixture that advertised IPC v2 produced the version-mismatch screen. A restart of the real test daemon preserved the GUI's last snapshot during the disconnect and refreshed it after reconnect. In a separate macOS run, a test-only timer invoked the native window close operation. No dashboard IPC connection opened during 6.5 seconds hidden. Opening the app through Launch Services refreshed on the same GUI PID. Exiting the GUI left both real daemon-owned fixture workers, their scheduler and the separately started native notification helper running. [Native window screenshots](https://github.com/itguy614/roost/tree/ba00eeae14775014e0d88d7d02c4efb6037289df)

Process launch to the first screen capture with a usable shell and real table was 0.76 s in light mode and 0.58 s in dark mode on this host. In these two launches the same first capture contained both the shell and the real project snapshot. The offline state appeared at 0.59 s and 0.58 s respectively. Timing came from screenshot sampling during four launches.

The optimized resource smoke ran the same two test projects, two fixture workers and one fixture scheduler in all three observed phases. Queue probes were off. The daemon IPC p95 is from `daemon.status` over a persistent client connection. CPU is percent of one logical core and memory is peak summed RSS in MiB for the listed process group.

| Process group | GUI absent CPU / RSS | GUI open CPU / RSS | GUI hidden CPU / RSS |
| --- | ---: | ---: | ---: |
| Daemon and descendants | 2.205% / 39.73 MiB | 2.058% / 39.64 MiB | 1.960% / 39.48 MiB |
| Standalone notification helper | 0.098% / 32.38 MiB | 0.147% / 32.20 MiB | 0.049% / 32.17 MiB |
| Tauri GUI host | — | 0.098% / 104.77 MiB | 0.049% / 105.38 MiB |
| Three WebKit processes started with the GUI | — | 0.686% / 90.55 MiB | 0.294% / 87.94 MiB |
| Daemon status IPC p95 | 2.46 ms | 1.09 ms | 1.00 ms |

Each phase lasted 20.4 s. The hidden arm used the native test-only close trigger. The daemon alone peaked at 11.67 MiB in that arm. The WebKit grouping was estimated from the new process IDs in the launch interval. This smoke establishes costs for the small fixture workload. The approved 12% backend envelope continues to apply to the established full backend workload and excludes the GUI and WebKit. These measurements do not verify the macOS minimum, Intel, LaunchAgent, distribution or extended release reliability gates.

## Clean UI review evidence

The optimized regular and showcase bundles passed strict local signature verification. Real macOS captures show the live dashboard, offline state and development showcase in light and dark mode. The regular build emitted no showcase chunk. The first captured populated dashboard appeared after 1.07 s in light mode and 0.59 s in dark mode. Offline appeared after 0.61 s in each appearance. [Clean UI native screenshots](https://github.com/itguy614/roost/tree/01fe7f4253fcb7e77b6b81e461484480f88a41cf)

The short resource rerun used two test projects, two fixture workers, one fixture scheduler and the standalone helper. Queue probes were off. Each phase lasted about 20.4 s. CPU is percent of one logical core and RSS is peak summed MiB for the process group. WebKit attribution uses the three new process IDs observed at GUI launch.

| Process group | GUI absent CPU / RSS | GUI open CPU / RSS |
| --- | ---: | ---: |
| Daemon and descendants | 1.962% / 39.77 MiB | 2.059% / 39.58 MiB |
| Standalone notification helper | 0.098% / 32.53 MiB | 0.147% / 32.30 MiB |
| Tauri GUI host | — | 0.147% / 105.69 MiB |
| WebKit processes started with the GUI | — | 1.029% / 111.75 MiB |
| Daemon status IPC p95 | 2.39 ms | 2.68 ms |

The daemon reconnected during the native smoke. Both fixture workers, the scheduler and the helper kept running after GUI exit in the resource run. Automated accessibility checks cover keyboard focus handoff, table and navigation semantics, and palette contrast. A manual VoiceOver pass remains open. The production frontend emitted approximately 590 kB JS before gzip (189 kB gzipped), triggering Vite's chunk-size warning. These short fixture measurements leave the full backend budget and platform release gates in place.

## Portable configuration in Project Settings

Open a registered project’s **Settings** tab. Roost checks the root-level `.roost.json` when opening Settings, reconnecting, or refreshing a changed project revision. Use **Check file** or **More actions → Check file again** after editing the file externally. A changed, missing, or invalid source leaves the last applied configuration in effect.

- **Review and attach** or **Review file changes** shows the effective settings and proposed values side by side. Retired profiles keep their history and identities. The dialog discloses local settings and any saved PHP executable that takes precedence over the file’s provider.
- **Apply to [project]** submits the exact daemon review. For substantive changes, stop workers and the scheduler in Overview and wait for cleanup. If saved worker or scheduler observations are unavailable, refresh Project Settings and review again. A stale rejection refreshes the source status and leaves the next review to you. A lost reply uses **Check receipt** with the original request and UUID.
- **Export portable settings** opens a native save dialog. Export excludes machine-local settings and retired services, and requires a new destination separate from the project’s source, even if that source is currently absent. Cancel writes nothing.
- **Detach portable file** confirms the project and turns its effective settings into local settings. The file stays on disk and retired services stay disabled. An attached project still permits local executable and daemon autostart changes under their existing safety checks.

The desktop does its reads and mutations over negotiated IPC. See the [portable manifest contract](../../docs/portable-config-proposal.md) and [backend verification](../../docs/portable-config-verification.md).

Run the real bridge regression from the repository root after building the daemon.

```sh
cargo build --workspace --locked
ROOST_SMOKE_DAEMON="$PWD/target/debug/roost-daemon" \
  cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked \
  real_daemon_portable_bridge -- --ignored --nocapture
```

### Owner acceptance for the native export

Use a disposable daemon and stopped project so the check can compare both saved configuration and process observations. From the repository root, build the optimized bundle and verify its local signature using the commands above. Then run the following in the same terminal. The fixture needs `jq` and a built CLI and daemon.

```sh
cargo build --workspace --locked
export ROOST_EXPORT_FIXTURE="$(mktemp -d /private/tmp/roost-export.XXXXXX)"
mkdir "$ROOST_EXPORT_FIXTURE/project" "$ROOST_EXPORT_FIXTURE/destination"
touch "$ROOST_EXPORT_FIXTURE/project/artisan"
cat > "$ROOST_EXPORT_FIXTURE/project/.roost.json" <<'JSON'
{"version":1,"name":"Portable Export QA","php":{"provider":"system"},"workers":[{"key":"reports","name":"Reports","connection":"database","queues":["critical","default"]}],"scheduler":{"enabled":true}}
JSON

target/debug/roost-daemon --state-dir "$ROOST_EXPORT_FIXTURE/state" > "$ROOST_EXPORT_FIXTURE/daemon.log" 2>&1 &
ROOST_EXPORT_DAEMON_PID=$!
roost_export_cli() { target/debug/roost --state-dir "$ROOST_EXPORT_FIXTURE/state" "$@"; }
for attempt in 1 2 3 4 5 6 7 8 9 10; do
  roost_export_cli daemon status >/dev/null 2>&1 && break
  sleep 1
done
ROOST_EXPORT_ID=$(roost_export_cli project add "$ROOST_EXPORT_FIXTURE/project" | jq -er '.result.id')
roost_export_cli config validate "$ROOST_EXPORT_ID" | jq -e '.review' > "$ROOST_EXPORT_FIXTURE/review.json"
roost_export_cli config apply "$ROOST_EXPORT_ID" --review "$ROOST_EXPORT_FIXTURE/review.json" \
  --operation-id "$(uuidgen | tr '[:upper:]' '[:lower:]')"
cp "$ROOST_EXPORT_FIXTURE/project/.roost.json" "$ROOST_EXPORT_FIXTURE/original.json"

snapshot_export_project() {
  roost_export_cli config get "$ROOST_EXPORT_ID" | jq -S . > "$ROOST_EXPORT_FIXTURE/$1-config.json"
  roost_export_cli process list "$ROOST_EXPORT_ID" | jq -S . > "$ROOST_EXPORT_FIXTURE/$1-workers.json"
  roost_export_cli scheduler status "$ROOST_EXPORT_ID" | jq -S . > "$ROOST_EXPORT_FIXTURE/$1-scheduler.json"
}
snapshot_export_project before
printf 'Choose this directory in the save panel: %s\n' "$ROOST_EXPORT_FIXTURE/destination"
ROOST_DESKTOP_STATE_DIR="$ROOST_EXPORT_FIXTURE/state" \
  apps/desktop/src-tauri/target/release/bundle/macos/Roost.app/Contents/MacOS/roost-desktop &
```

In **Portable Export QA → Settings**, open **More actions → Export portable settings**. In the macOS save panel, press **Command–Shift–G**, enter the printed destination directory, and save as `roost-config.json`. Confirm the success toast, then run these checks in the original terminal.

```sh
ROOST_EXPORTED_FILE="$ROOST_EXPORT_FIXTURE/destination/roost-config.json"
test -f "$ROOST_EXPORTED_FILE" &&
  roost_export_cli config export "$ROOST_EXPORT_ID" | jq -S . > "$ROOST_EXPORT_FIXTURE/expected.json"
jq -S . "$ROOST_EXPORTED_FILE" > "$ROOST_EXPORT_FIXTURE/exported.json"
snapshot_export_project after
diff -u "$ROOST_EXPORT_FIXTURE/expected.json" "$ROOST_EXPORT_FIXTURE/exported.json" &&
  cmp "$ROOST_EXPORT_FIXTURE/original.json" "$ROOST_EXPORT_FIXTURE/project/.roost.json" &&
  diff -u "$ROOST_EXPORT_FIXTURE/before-config.json" "$ROOST_EXPORT_FIXTURE/after-config.json" &&
  diff -u "$ROOST_EXPORT_FIXTURE/before-workers.json" "$ROOST_EXPORT_FIXTURE/after-workers.json" &&
  diff -u "$ROOST_EXPORT_FIXTURE/before-scheduler.json" "$ROOST_EXPORT_FIXTURE/after-scheduler.json" &&
  printf 'Native export accepted\n'
```

Quit the fixture desktop, then stop its daemon with `kill "$ROOST_EXPORT_DAEMON_PID"`. These checks use the native app for export and the CLI only for verification.

## Project diagnostics

Open a registered project and choose **Diagnostics**. **Logs** shows a bounded snapshot of the selected process source. Use **Workers** or **Scheduler**, select a stream, and use **Pause** when reading an excerpt. Pause keeps the current snapshot and its read time through window hiding and reopening, even if an automatic read finishes after Pause. Switching source clears the previous output. Use **Refresh** for a single read while paused, or **Resume** to restart automatic reads. Roost refreshes visible logs five seconds after each successful read and backs off after failures. Hidden views stop requesting output. A failed read can leave the last successful snapshot visible with its original read time. The rendered excerpt is limited to 128 summaries and 64 KiB of process text per response. Daemon retention and rotation can leave other gaps.

**Crashes** reads persisted reports when opened, when changing source, or on explicit Refresh. Open a report for its exit details and retained output. Reports distinguish captured output with no lines, unavailable output, and a limited excerpt. The underlying list RPC may reconcile completed orphan leases. The bridge checks project and report identity before admitting a crash detail. Redaction is best effort. Treat output as potentially sensitive even when a credential warning is absent. The view renders process text without interpreting markup or terminal escape codes.

For a smoke test, use the isolated fixture above. Confirm that switching to Scheduler replaces worker output. Change the fixture's `artisan` content to `trace_fail`, explicitly restart workers, and open the stored report after the unexpected exit. Verify the error and stack context appear while the fixture credential stays redacted. Check Back returns focus to the report entry, the scheduler remains independent, disconnect labels the last snapshot as stale, and switching project clears it.

### Metrics and resource alerts

From a project, open **Diagnostics → Metrics**. **Processes** shows current owned worker and scheduler generations with CPU, RSS, peak RSS and uptime. Select a process to open its profile history, or choose **History** and select a profile. **Queues** shows pending ready jobs and probe availability. Queue history remains available after opt-out and can be narrowed by connection and queue.

Diagnostics displays metric and alert times in the Mac’s local time zone. The UTC offset distinguishes repeated clock times during daylight-saving changes. History scans pin the selected time window and Raw or 5-minute resolution in UTC. The requested range and loaded extent are shown separately. Use **Load more history** for the next 128 rows. A scan retains up to 512 rows across all matching generations or queue identities. Narrow the scope or move to another range if the selected series falls outside the loaded rows. **View data** shows values and observation coverage in a keyboard-accessible table. A transient disconnect preserves the last read time, loaded rows, and cursor as stale. On reconnect, the next page request sends the original cursor through the daemon for validation. Retention can interrupt a scan, including before any rows appear. **Continue from retained history** replaces any earlier excerpt and shows the retention gap. A database lineage change clears the chart, table and cursor until **Reload range** starts a new scan.

**Diagnostics → Alerts** shows retained resource-alert episodes. **Older alerts** replaces the current page with older retained episodes. **Latest alerts** returns to the newest page. Open an episode for its generation, trigger, rule revision, current evidence and restart disposition. **Attempt charged** records the daemon's durable budget charge. Check **Workers** for observed process state. History and Alerts refresh on request. Visible Process and Queue current refresh after five and ten seconds respectively, and hidden views stop scheduled reads.

For a reproducible daemon fixture, see the [process metrics demo](../../docs/process-metrics.md#cli-demonstration), [queue fixtures](../../docs/queue-metrics.md#validation-and-cost-reproduction), and [resource alert demo](../../docs/alerts-and-events.md#disposable-cli-demo). Compare chart and table data with the CLI for the same profile, queue identity, resolution and UTC range.
