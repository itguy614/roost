# Milestone 5.4 Slice 2 — Native menu-bar verification

> **Revision note:** The initial implementation measurements, captures, and blockers below are historical. The final source-review correction and current-head native/resource evidence are recorded in [Final review follow-up — 2026-12-15](#final-review-follow-up--2026-12-15), which supersedes earlier “unmeasured” statements for the checks it covers. Physical keyboard and VoiceOver acceptance remain open.

**Status:** Implementation evidence for the draft Slice 2 PR. This report is not a merge approval. The source tree was based on merged Slice 1 revision `311ad3149ea1912f3f9cdaff499789ecf78417b4`; the optimized native app tested here has executable SHA-256 `0fa481209863b42013b32f9b9fff0ea093b53602fb4a94a97761def2c20564a0`. The final PR commit records the exact source revision. The binary was built after the Slice 2 code changes; later edits for this report are documentation only.

The test fixture used an isolated state directory, 14 registered projects, and a project with 32 worker instances. Queue probes were disabled. The workers were deliberately started and then stopped through Roost; the final process-list check found all 32 instances in `stopped` state with no remaining process identity. The GUI was quit through AppleScript's application quit event. It exited while the daemon remained alive. The isolated daemon was then stopped normally. No unrelated daemon or notification helper was touched.

## Implementation and lifecycle observations

- One event subscription opened for the desktop and remained active while the main window was hidden and the tray remained available. Logs and metric interests were released on hide. No hidden WebView notification was left outstanding. Explicit GUI Quit closed the event stream and released desktop-owned feed resources; the daemon and its workers remained independently owned.
- The app's existing Dashboard snapshot reads occurred while its window was visible and stopped after `window_hidden`. They are not tray polling. The closed menu caused no periodic tray-specific project-summary reads. Opening the menu caused one bounded complete status refresh; traces reported all 14 projects and summaries, not just the Dashboard page.
- The native refresh sample comprised 10 successful menu opens with 14 projects and 32 desired/running workers. Latency was p50 12 ms, p95 14 ms, maximum 14 ms, measured from tray-menu activation through completion of the native status refresh. This is below the owner-approved 1 s screening limit for this fixture.
- UUID-based project selection navigated to the intended project while the main window was hidden. The selected project rendered correctly at normal and 720 × 460 window dimensions. Repeated project navigation uses a monotonically increasing activation revision so stale responses cannot replace a newer selection. Missing projects use the existing safe fallback.
- The bounded project submenu displayed at most 12 projects, truncated long labels, and exposed “Show All Projects…” for the remaining projects. Duplicate names include a UUID prefix that is lengthened until unique.
- The event attention test generated one retained worker crash event. The native menu displayed its process-failure attention without treating that event as authoritative current process state.
- Offline status preserved the last known aggregate with an explicit stale age and helper state. It did not present missing observations as zero or healthy.

## Automated checks

Results from the latest implementation run:

- `cargo fmt --all` — passed.
- `cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings` — passed.
- `cargo clippy --workspace --all-targets -- -D warnings` — passed.
- `cargo test --workspace` — passed; existing metrics/alert diagnostics were emitted during the run and remain tracked in Milestone 6 reliability work.
- `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` — 30 passed, 6 ignored.
- `npm --prefix apps/desktop run typecheck` — passed.
- Frontend lint — passed.
- Full frontend suite — 187 passed, 1 failed. The failure was `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`, an existing intermittent Issue #6 scheduler-observation failure. Its assertion was not weakened.
- `npm --prefix apps/desktop run tauri -- build --bundles app` — passed.
- `codesign --verify --deep --strict` on the optimized app — passed.
- Production bundle: 668.73 kB minified (210.46 kB gzip); the existing Vite chunk-size warning remains visible and was not suppressed.
- Native Dashboard navigation regression tests cover malformed and stale activation revisions and listener cleanup.

## Resource screening (initial run; historical)

The following are short fixture-specific measurements, not a complete cumulative resource acceptance run.

| Measurement | Observed | Assessment |
| --- | ---: | --- |
| Menu-open native status refresh, 10 samples | p95 14 ms | Passes the 1 s screening limit for this fixture |
| `event.get`, 100 CLI invocations with 32 workers active | p50 2.767 ms; p95 3.134 ms; max 4.123 ms | Passes the 100 ms screen; boundary includes CLI process startup and local IPC, so it is conservative and not a pure IPC-only latency |
| GUI host physical footprint | 33 MiB | Short sample |
| WebKit WebContent physical footprint | 62 MiB | Short sample; attribution was to the running app's inspected WebKit child in this isolated run |
| WebKit GPU physical footprint | 17 MiB | Short sample; observed historical per-process peak 142 MiB |
| WebKit Networking physical footprint | about 5.9 MiB | Short sample |
| Total observed GUI/WebKit physical footprint | about 117 MiB | Current sample, not a proposed ceiling or matched baseline |
| Short per-process CPU samples | approximately 0% GUI/WebKit; daemon sample 0.7% | Not sufficient to establish a sustained CPU budget |
| Daemon RSS | about 18.5 MiB in the earlier fixture sample | Below the 50 MB limit in that sample; no matched daemon CPU baseline |

The loaded `event.get` run used the 32-worker fixture and the retained crash event. The measurement started before each CLI process launch and ended after its response, across 100 successful invocations. This tests the public CLI-to-local-IPC path under worker load, but does not include eight optional queue-probe projects.

Still **unmeasured or not established**:

- Quiet and noisy tray-only combined frontend CPU against the 1% and 2% limits.
- Incremental quiet daemon CPU attributable to the tray against the 0.5 percentage-point limit; a matched no-tray baseline was not collected.
- The full cumulative 12% backend CPU envelope with eight enabled queue-probe projects.
- Sustained event-frame and bridge-notification rates, outstanding-notification peak under prolonged load, and ordinary IPC p95 under the cumulative workload.
- A matched tray memory baseline, so no additional absolute tray memory ceiling is proposed.
- Long-duration event churn and quiet-tray CPU behavior.

Do not interpret the short CPU samples as passing the tray-specific CPU limits. The isolated backend test warnings about resource alert evaluation and metrics sampling remain existing Milestone 6 reliability findings.

## Native screenshot evidence (initial run; historical)

Screenshots are actual captures from the optimized native app. Native macOS menus were captured in the system's Light appearance. The app's own light/dark screenshots show application appearance at both supported window sizes; they do not establish a Dark native menu capture.

| Evidence | Capture |
| --- | --- |
| Native menu, Light | ![Native Light menu](ui/evidence/m5.4-menubar/menu-light.png) |
| Native menu, healthy 32-worker aggregate | ![Healthy worker aggregate](ui/evidence/m5.4-menubar/menu-healthy-32-workers.png) |
| Native menu, recent process-failure attention | ![Native menu attention](ui/evidence/m5.4-menubar/menu-attention-light.png) |
| Native menu, offline and stale state | ![Offline and stale native menu](ui/evidence/m5.4-menubar/menu-offline-stale-light.png) |
| Native bounded project submenu | ![Bounded project submenu](ui/evidence/m5.4-menubar/projects-menu-light.png) |
| App window, Light, normal size | ![Light app window](ui/evidence/m5.4-menubar/window-light.png) |
| App window, Dark, normal size | ![Dark app window](ui/evidence/m5.4-menubar/window-dark.png) |
| App window, Light, minimum size | ![Light app minimum window](ui/evidence/m5.4-menubar/window-minimum-light.png) |
| App window, Dark, minimum size | ![Dark app minimum window](ui/evidence/m5.4-menubar/window-minimum-dark.png) |
| Project navigation at minimum size, Dark | ![Project at minimum window](ui/evidence/m5.4-menubar/project-navigation-minimum-dark.png) |
| Project navigation, Light | ![Project navigation](ui/evidence/m5.4-menubar/navigation-light.png) |
| Project navigation at minimum size, Light | ![Project navigation at minimum size](ui/evidence/m5.4-menubar/navigation-minimum-light.png) |

The native macOS menu remained Light even after a disposable attempt to change the system appearance. No Dark native menu screenshot is included or claimed. The helper showed `unknown`/stale in the isolated environment; no screenshot claims notification presentation or helper delivery success.

## Owner-run interaction and accessibility checklist

These checks require physical interaction or the owner's configured accessibility environment and remain open:

- [x] Capture and inspect the actual native menu in macOS Dark appearance (current-head capture linked below).
- [ ] Navigate the menu and project submenu using the physical keyboard; verify VoiceOver labels and traversal.
- [ ] Verify native focus and activation when opening the menu while the app is hidden, minimized, or closed.
- [ ] Confirm VoiceOver navigation in the main app at normal and minimum size.
- [x] Capture native Light and Dark menu appearance through macOS system appearance settings (current-head captures linked below).

Automated UUID navigation, activation-generation fencing, hidden-window release, and menu refresh were exercised. Automated checks do not substitute for manual VoiceOver or physical keyboard acceptance.

## Remaining acceptance at the initial run (historical)

Keep this PR in draft for independent review. The five tray screening limits remain the acceptance policy; short fixture measurements only establish the two latency screens above. Native Dark menu capture, manual keyboard and VoiceOver checks, matched tray CPU comparison, cumulative backend measurement including queue probes, and full tray-specific resource accounting remain outstanding. Slice 3 notification click-through remains separately scoped and unauthorized by this implementation PR.

## PR #41 review follow-up

This section records the focused correction run after the initial evidence above. The source changes were verified locally and are returned to the reviewer on PR #41; the exact source commit is recorded in the PR's **Codex — ready for review** comment. The earlier screenshots and measurements in this report predate these corrections and are not represented as captures or resource results for the follow-up build.

- **Stable event transport:** Tray-owned event transport now uses one global activation identity while tray interest exists. The selected window project is carried separately as presentation scope, so changing Projects/Alerts interest or hiding/reopening the window does not replace the event activation or applied checkpoint. A focused transport test confirms unrelated global events do not dirty the selected project's canonical Alerts snapshot.
- **Native menu dispatch:** The installed Tauri 2.11.5 menu implementation uses synchronous main-thread dispatch for menu setters. Roost now prepares immutable presentation data outside shared locks and serializes presentation on a blocking worker; it takes no coordinator, observation, or menu-handle registry lock across a Tauri menu operation. The request revision is checked immediately before native application. Focused revision and aggregation tests pass. A fresh native repeated-open/delayed-response responsiveness screen was not obtained in this run.
- **Attention lineage:** Recent attention records retain event lineage and activation generation. The menu calls an event “Latest” only for the matching healthy live feed; during reconnect/fallback it labels the event earlier or unverified and reports feed health and event age. A lineage change is presented as previous history. No expiration policy was added.
- **Navigation readiness:** Native activation retains only the latest route until the frontend listener announces readiness. The frontend acknowledges a valid route revision; stale acknowledgements cannot clear a newer route. Deterministic tests cover pre-readiness delivery, latest-intent replacement, exact-revision acknowledgement and stale frontend revisions. Existing selected-project reads preserve off-page lookup and deleted-project fallback behavior.
- **Status-item asset and labels:** The status item now loads the dedicated 128 × 128 monochrome template raster generated from `icons/roost-template.svg`, based on the approved rooster paths, rather than template-rendering the multicolor application icon. Final menu labels are collision-checked after whitespace/control normalization and truncation, including when status text is also identical.

### Follow-up checks

- `cargo fmt --all -- --check` and `git diff --check` — passed.
- `cargo clippy --workspace --all-targets -- -D warnings` — passed.
- `cargo test --workspace` — passed, including the existing ignored benchmark; see command output for per-crate totals.
- `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` — 36 passed, 6 ignored.
- Focused desktop feed tests — 8 passed; menu tests — 7 passed; transport tests — 4 passed.
- Frontend lint, typecheck and production frontend build — passed. The bundle is 668.92 kB minified (210.50 kB gzip); the existing Vite chunk warning remains.
- Frontend reliability comparison: the first candidate full run was 186 passed/3 failed, including the known PortableConfiguration scheduler-observation cases. The candidate PortableConfiguration file also had one isolated failure (`requires a fresh review after a scheduler observation is changed`, 18/19); the same file passed 19/19 at base `e712f2e`, and its component and test source are unchanged by this PR. A sequential full-suite comparison then passed base 188/188 and candidate 189/189. Preserve this timing-sensitive failure in Issue #6; no assertions or deadlines were changed.
- Optimized Tauri app build passed. The bundle was ad-hoc signed for local verification and `codesign --verify --deep --strict` passed. Executable SHA-256: `c6b94867638bd1442fd403c0ae979f95399929b3a8d834e3e549adfd8d6c87b1`. This is local build verification, not Developer ID distribution signing.

### Still open at the time of the initial run (superseded where noted below)

The owner-approved five-minute quiet/noisy tray CPU screens and matched incremental quiet-daemon CPU screen remain unmeasured. The available isolated state has 14 projects but no enabled queue-probe projects, and this host has unrelated WebKit renderer processes. Non-privileged process attribution sufficient to include all app-owned/replacement WebKit renderers was not available, so no combined frontend CPU or app-attributable physical-footprint result is claimed. Current event-frame/bridge rates, outstanding notification peak, cumulative eight-queue-project backend budget, and a fresh post-correction menu-refresh p95 are also not re-established.

The current binary passed build and signature verification, but an updated actual native menu screenshot was not captured in this run. The prior native light menu and normal/minimum app screenshots above are historical evidence only; native dark menu, physical keyboard/focus and VoiceOver checks remain open. The template asset is source-verified and bundled, not pixel-verified in a fresh menu capture.

The following original requirements remain open and are not waived: quiet/noisy CPU limits, incremental daemon CPU limit, matched memory baseline, full cumulative workload, subscription-count/lifecycle screens, fresh native menu pixels, physical menu keyboard navigation, VoiceOver, and all existing Issue #6/#7/#11 and Milestone 6 acceptance gates. No Tray CPU or memory limit is claimed to pass from the short frontend tests or optimized build.

## Independent re-review correction run — 2026-12-15

The focused corrections are implemented in the source revision identified by the latest **Codex — ready for review** PR comment. The prior measurements and screenshots above remain historical and are not attributed to this revision.

- **Bounded presentation:** Native updates now pass through one presenter worker with at most one active and one latest pending immutable presentation. Pending work is ordered by request revision and phase (`Updating` before `Final`); a newer final result replaces any older queued phase. Cached observations are published under a revision gate, and stale results are fenced again immediately before native menu application. No observation, feed coordinator, presentation-queue, or menu-item registry lock is held while Tauri synchronously dispatches menu operations to AppKit. `menu_status_refresh` timing now ends after the final native setters return, rather than when presentation is merely scheduled. Deterministic tests cover reversed same-revision phase arrival, 99 refresh revisions coalescing behind a slow active job, timeout followed by recovery, and rejection of a displaced cached observation.
- **Attention commit and lineage:** Event attention is now returned as a candidate only after the complete page/frame has validated. The candidate and validated cursor/checkpoint/health are applied together under the coordinator activation fence. A malformed trailing event cannot partially publish attention or advance the visible applied checkpoint. The menu labels an event as previous history only when its lineage differs from the checkpoint lineage; unknown current history remains explicitly unknown, while the Alerts lane's lineage notice remains independent. Focused tests cover matching new-lineage attention during fallback, unknown lineage, mismatched lineage, and malformed trailing records.
- **Project submenu and startup:** Show All Projects is removed before rebuilding project entries and re-appended as the last entry on every refresh. Threshold/order tests cover repeated 14-project refreshes and crossing the 12-project bound. Setup now requests one bounded startup snapshot; tray menu activation requests the existing bounded refresh. There is still no closed-menu periodic summary polling.
- **Automated verification:** `cargo fmt --all -- --check`, strict workspace Clippy, `cargo test --workspace`, strict desktop Clippy, and the complete Tauri desktop Rust suite pass. Latest desktop suite: 42 passed, 6 ignored (real-daemon tests requiring external fixture executables). The frontend run reported 188 passed and one failure: `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`. This is the previously tracked Issue #6 scheduler-observation timing failure; this PR changes no frontend files, and the test/assertion/deadline are unchanged. Frontend lint and typecheck passed. The optimized Tauri app build and ad-hoc local bundle signature verification passed; this is not Developer ID distribution signing.

### Resource and native-evidence blocker from the earlier review (superseded below)

No new tray CPU or memory measurements are claimed. This host has only `/Library/Developer/CommandLineTools`; `xcrun xctrace list templates` returns `unable to find utility "xctrace", not a developer tool or in PATH`. The available ownership inspection command, `launchctl procinfo <pid>`, returns `This subcommand requires root privileges` for the current non-root user (uid 501). The present isolated state also has no enabled queue-probe projects. Consequently this run cannot reliably attribute all concurrent/replacement WebKit renderers to Roost or establish the matched eight-queue-project workload. No unrelated renderer was counted, no permission escalation was attempted, and no inconclusive CPU/physical-footprint comparison is reported as acceptance evidence.

**Concrete alternative:** run the approved matched five-minute quiet/noisy and cumulative screens on a disposable macOS test host/account with full Xcode Instruments available and an isolated eight-project opt-in queue-probe fixture. Use Instruments process responsibility/physical-footprint attribution for the GUI host and every overlapping/replacement WebKit process, and retain raw traces plus subscription/request counters. This permits the reviewer to validate ownership rather than infer it from process age or parentage. Until that environment is available, the approved tray CPU, daemon increment, cumulative backend, request/frame/lifecycle and matched-memory screens remain blockers.


## Final review follow-up — 2026-12-15

**Exact tested source revision:** `83eff8ea6ae8e5f23edb764b4819c5d36db76448` (`83eff8e`). The PR remains draft. The optimized GUI and daemon binaries were rebuilt from this source. GUI executable SHA-256: `4d6e39e343831b8f9e2b59ef196855f6271e245525517db845e80930ee9b40dc`; daemon executable SHA-256: `8a8ffc2483815f41d4b4821413af294852a32e3527d634817c53883266d0b101`.

### Final presentation-order correction

`MenuPresentationQueue` now retains a persistent high-water order `(request revision, presentation phase)` across pending work, dequeue, and idle periods. Observation publication and enqueue are checked together against that order, so a delayed Updating value cannot overwrite a Final value for the same revision after the Final has been taken or applied. No shared coordinator lock is held across native menu application. Focused tests cover coalescing, stale work while pending, Final-taken then late Updating, and Final-applied then late Updating. Native application traces distinguish `presentation_applied`, `presentation_partial_error`, and displaced work; only fully applied refreshes were used in the latency sample.

### Five-minute native screening (initial; WebContent-only frontend attribution)

The matched fixture ran on Apple Silicon macOS 26.6.2 (25G83): 31 loaded supervised workers, one scheduler, eight enabled Laravel queue-probe projects, and 32 selectors per project. Each queue project was reported ready; 240 PHP probes completed in each five-minute phase. Process attribution used the temporary, non-shipping `responsibility_get_pid_responsible_for_pid` measurement helper. It was checked against the current Roost launch and unrelated WebKit processes; no attribution was inferred from PID age or parentage. This initial harness selected only WebKit WebContent. Its reported `webkit_cpu_pct`, WebKit RSS/physical footprint and combined GUI/WebKit totals omitted GPU and Networking roles. They are retained as historical observations and are superseded for combined frontend accounting by the corrected all-role screen below. The raw one-second measurements are in [the initial screening JSON](ui/evidence/m5.4-menubar/tray-screen-2026-12-15.json); the temporary harness and raw logs remain outside the repository.

| Five-minute phase | Combined GUI + attributed WebKit CPU | GUI host / WebKit CPU | Daemon own CPU | Combined backend CPU* | Daemon RSS peak | GUI host RSS / physical peak | WebKit RSS / physical peak | Ordinary IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Matched no-GUI baseline | 0% | 0% / 0% | 0.492% | 7.126% | 14.00 MiB | — | — | 0.377 ms |
| Quiet tray only | 0.089% | 0.003% / 0.086% | 0.529% | 7.183% | 14.03 MiB | 124.05 MiB / 35.67 MiB | 75.02 MiB / 81.27 MiB | 0.208 ms |
| Noisy event tray only | 0.058% | 0.004% / 0.055% | 0.634% | 7.535% | 14.44 MiB | 123.59 MiB / 34.97 MiB | 75.00 MiB / 78.74 MiB | 0.186 ms |

CPU is percent of one logical core. `Combined backend CPU` follows the established daemon-own + reaped-child + live-guardian-own + Redis accounting; PHP-probe CPU is separately cross-checked from the Laravel fixture's usage files and is already represented by the reaped-child accounting, so it is not added twice. The measured tray increment to daemon-own CPU over the matched quiet baseline is **0.037 percentage points**. The largest combined backend result was 7.535%, below the 12% envelope; daemon-own CPU peaked at 0.634%, below 5%, and daemon RSS peaked at 14.44 MiB, below 50 MB.

During the noisy five-minute phase, 61 new retained `resource_threshold` events were observed. The feed emitted 71 frames over the GUI-active measurement window (including heartbeats); the feed frames are not a count of individual events. Ten of ten measured menu openings completed native presentation, with refresh latency **p95 9 ms** (range 7–9 ms). One hundred retained `event.get` IPC calls measured **p50 0.327 ms, p95 2.967 ms, p99 33.536 ms**. The per-second ordinary `daemon.status` IPC p95 was under 0.4 ms in each phase. Menu diagnostics recorded 14 refresh requests/status reads and 14 successful presentations total, including startup and capture/quit interactions, with zero partial presentation errors. No periodic reads occurred with the menu closed.

The main window was hidden for tray phases: zero Dashboard reads occurred after `window_hidden`, zero Metrics subscriptions opened, one global Events stream opened, and no WebView bridge notification was emitted while hidden. The actual **Quit Roost** status-menu item exited the GUI with code 0 and the event stream close was observed; the isolated daemon, 31 workers, scheduler, and queue probes were then cleaned up by the harness. All 32 worker/scheduler process identities and generations were unchanged across the phases. The initial WebContent-only memory totals are not complete app-attributable memory observations. The owner-approved pre-tray GUI memory comparison is deferred; no absolute tray memory ceiling is proposed.

The final fixture emitted **four** `queue metric batch could not commit` warnings and **17** `resource alert evaluation did not finish` warnings. They were privacy-safe generic lines with no underlying cause established. The resource-threshold event stream remained active and produced the 61 new events, but the warnings do not establish that every alert cycle completed. Preserve these observations in the existing Issue #7 database/alert reliability investigation; do not attribute them to the menu work.

### Current-head native screenshots

These are privacy-cropped captures of the actual native macOS menu from the optimized application on the exact tested source revision above, with the system appearance set through macOS to Light and Dark respectively. The crops were inspected directly: they show the monochrome rooster template item, native appearance, full aggregate, helper/permission uncertainty, event attention, navigation entries, and Quit Roost. Neighboring desktop content was excluded from the committed captures.

| Native Light | Native Dark |
| --- | --- |
| ![Native Roost menu in macOS Light appearance](ui/evidence/m5.4-menubar/menu-followup-light-2026-12-15.png) | ![Native Roost menu in macOS Dark appearance](ui/evidence/m5.4-menubar/menu-followup-dark-2026-12-15.png) |

The menu shows 14 registered projects and 31/31 workers plus 1/1 scheduler. The notification helper and OS permission are explicitly `Unknown`; this does not imply visible notification presentation. The prior normal/minimum app-window captures are unchanged by this menu-only follow-up and remain the window evidence; the fresh captures above verify the changed native menu pixels. Physical keyboard menu/submenu operation, owner-system focus behavior, and VoiceOver remain owner-run checks and are **not** claimed passed.

### Automated verification and remaining gates

The exact tested revision passed `cargo fmt --all -- --check`, `git diff --check`, strict workspace Clippy, strict desktop Clippy, and `cargo test --workspace`. The desktop Tauri suite passed **44 tests, 6 ignored**. Frontend lint and typecheck passed. The full frontend suite reported **188 passed, 1 failed** at the existing Issue #6 case `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`; no frontend source, assertion, or deadline changed. The optimized Tauri app build and local ad-hoc signature verification passed; this is not Developer ID distribution signing. The existing 668.92 kB minified JavaScript bundle warning is unchanged.

The menu-refresh and loaded `event.get` latency screens pass on this fixture. **The quiet/noisy GUI + WebKit CPU numbers in this section are incomplete and are not acceptance results:** the retained sampler selected only `WebKit.WebContent`, omitting app-attributable GPU and Networking processes. Corrected all-role measurements and their limitations are recorded below. The owner approved deferring the matched pre-tray GUI memory baseline to Milestone 6 integrated personal testing; current memory observations remain informational and do not establish a ceiling. Physical keyboard/focus and VoiceOver remain unverified owner checks, nonblocking for development PRs but mandatory before public release. Preserve the unresolved cause of the historical Dashboard interruption and all Issue #6, #7, #11 and Milestone 6 gates. Slice 3 remains separate.

## Reviewer follow-up — all-role WebKit accounting and accepted deferrals

### Corrected resource accounting

The preceding five-minute report measured frontend CPU using the app process and only WebKit WebContent. It omitted WebKit GPU and Networking roles, so its reported GUI + WebKit CPU and WebKit memory sums are incomplete. Retain those values as historical measurements only; they must not be used to claim the combined frontend CPU screens passed.

The focused per-role repeat ran on Apple Silicon macOS 26.6.2 (25G83) with the optimized application built from production source `83eff8ea6ae8e5f23edb764b4819c5d36db76448` (GUI executable SHA-256 `7d4532387c84f8a57f2258b0dd2de693a08d7e72c4d80040e59d35754413636d`). The disposable harness enumerated every process with a `com.apple.WebKit.*` executable and included it only when `responsibility_get_pid_responsible_for_pid` identified the launched Roost GUI as its responsible process. It accumulated CPU per PID and role, sampled each role's RSS and physical footprint, and included any simultaneous or replacement PIDs rather than selecting a single renderer. WebContent, GPU, and Networking were the only attributed roles in this run; one PID for each appeared through all sampled tray intervals, with no replacement or overlap. The fixture held 31 workers, one scheduler, eight enabled Laravel queue-probe projects, and 32 selectors per project; all projects remained ready and completed 240 PHP probes per phase. The no-GUI baseline and both five-minute tray phases used the same eight-project queue workload. CPU is percent of one logical core. The prior PR head was `96295da05e7e7acfba90cec54e6e7609a9806c49`; this follow-up changes documentation/evidence only, not product source. Sanitized per-phase summary and role-specific totals are in [the all-role screen JSON](ui/evidence/m5.4-menubar/tray-screen-all-webkit-roles-2026-12-16.json); the redacted one-second role, CPU, RSS and footprint samples are in [the raw samples JSONL](ui/evidence/m5.4-menubar/tray-screen-all-webkit-roles-2026-12-16.samples.jsonl).

| Phase | GUI CPU | WebKit GPU CPU | WebKit Networking CPU | WebKit WebContent CPU | Combined frontend | Daemon own CPU | Reaped children CPU | Guardians CPU | Redis CPU | Combined backend | Daemon RSS peak | Combined GUI + WebKit RSS peak | Combined GUI + WebKit physical peak | Status IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Matched no-GUI baseline, 8 queue projects | — | — | — | — | — | 0.672% | 5.249% | 1.713% | 0.046% | 7.679% | 13.98 MiB | — | — | 2.042 ms |
| Quiet tray, 8 queue projects | 0.006% | 0.036% | 0.0007% | 0.0813% | **0.124%** | 0.544% | 5.313% | 1.360% | 0.038% | 7.255% | 14.17 MiB | 249.875 MiB | 144.862 MiB | 0.202 ms |
| Noisy resource-event tray, 8 queue projects | 0.005% | 0.0346% | 0.0008% | 0.0515% | **0.092%** | 0.626% | 5.356% | 1.530% | 0.043% | 7.556% | 14.34 MiB | 249.891 MiB | 135.472 MiB | 0.191 ms |

The quiet/noisy combined frontend CPU meets its 1%/2% limits. Quiet daemon-own CPU changed by -0.128 percentage points from its matched queue-enabled baseline (below the +0.5 pp maximum); noisy daemon-own CPU changed by -0.046 pp. Current combined backend CPU peaked at 7.679% including the no-GUI baseline, below 12%; daemon-own CPU peaked at 0.672%, below 5%; daemon RSS peaked at 14.34 MiB, below 50 MB; and the worst sampled ordinary status IPC p95 was 2.042 ms, below 100 ms. Menu refresh completed in 10/10 attempts at p95 9 ms. One hundred loaded `event.get` CLI calls measured p50 0.346 ms, p95 1.246 ms, and p99 21.401 ms; this includes CLI startup and IPC and is below the 100 ms screen.

For the quiet phase, the role CPU contributions were GPU 0.036%, Networking 0.0007%, and WebContent 0.0813%; for noisy they were 0.0346%, 0.0008%, and 0.0515%. Role-specific RSS and physical peaks are also present in the JSON. The system-responsibility API was used only in the disposable harness, not in production. The one-second sampler can miss a service that starts and exits entirely between samples; no such replacement occurred in this run.

All-role memory observations were collected but no matched pre-tray GUI memory baseline exists. At simultaneous samples, combined GUI plus attributed WebKit RSS peaked at 249.875 MiB quiet and 249.891 MiB noisy; combined physical footprint peaked at 144.862 MiB quiet and 135.472 MiB noisy. These are observations, not pass/fail limits or a memory ceiling. Per owner decision, the matched pre-tray GUI memory baseline is deferred to Milestone 6 integrated personal testing.

The current tray fixture keeps queue probing enabled in its no-GUI, quiet-tray and noisy-event phases. This is a matched tray increment under the loaded queue workload; it is not a contemporaneous zero-versus-eight queue comparison. The separate accepted queue scaling evidence in [queue-metrics.md](queue-metrics.md) measured 7.00% combined backend CPU with zero enabled queue projects and 11.94% with eight, a **historical 4.94 percentage-point increment** against the approved 7-point ceiling. Its eight-project phase reported 4.73% Herd/PHP child CPU. The current matched fixture measured reaped-child CPU of 5.249% baseline, 5.313% quiet, and 5.356% noisy; those are from a separate run and are not combined with the historical comparison. The 12% combined-backend limit is not used as proof of the separate queue increment.

### Owner-approved limited deferrals

- **Matched pre-tray GUI memory baseline:** Kurt approved deferring this informational comparison to Milestone 6 integrated personal testing. Retain current memory observations; do not introduce an absolute tray memory ceiling or treat the deferral as a release-gate waiver.
- **Native status-row contrast:** In the installed Tauri 2.11.5/muda AppKit implementation, informational rows use `MenuItem::with_id(..., enabled = false)` and `set_enabled(false)` calls `NSMenuItem.setEnabled(false)`. macOS renders these rows in its disabled, dimmed style, as shown in the current actual pixels: [Light menu](ui/evidence/m5.4-menubar/menu-followup-light-2026-12-15.png) and [Dark menu](ui/evidence/m5.4-menubar/menu-followup-dark-2026-12-15.png). Making a no-op item enabled would create a misleading/dummy action; a readable custom static row would require a custom native menu view/architecture beyond the approved Tauri menu. Kurt approved keeping the native dim rows temporarily for the integrated personal-testing build. Track a native readability/accessibility follow-up in Milestone 6 Issue #7; this is not release acceptance.
- **Physical keyboard, focus, and VoiceOver:** Kurt approved keeping these owner-run checks open and nonblocking for development PRs. They remain mandatory before public release and are not claimed as passed.

The corrected per-role screen also recorded 61 new retained `resource_threshold` events, 82 event frames including heartbeats, one Events subscription, no Metrics subscription, no hidden Dashboard read, and no hidden WebView bridge notification. The event subscription closed after GUI Quit; the daemon, workers and scheduler remained independent, all 32 service identities were unchanged, and menu refresh and event lookup stayed within their limits. The earlier final fixture emitted four generic queue-batch-commit warnings and 17 generic alert-evaluation warnings under the eight-probe/resource-event workload. This per-role repeat emitted one queue-batch-commit warning and 26 generic alert-evaluation warnings in its isolated eight-probe/resource-event fixture. Their causes remain unknown; do not attribute them to the menu work. Preserve both runs' counts and conditions in Issue #7.

The above owner decisions do not relax any CPU, latency, backend, safety, or other release requirements. Preserve the historical incomplete frontend result and all Issue #6/#7/#11 follow-ups.
