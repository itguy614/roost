# Milestone 5.4 Slice 2 — Native menu-bar verification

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

## Resource screening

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

## Native screenshot evidence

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

- [ ] Inspect the actual native menu in macOS Dark appearance.
- [ ] Navigate the menu and project submenu using the physical keyboard; verify VoiceOver labels and traversal.
- [ ] Verify native focus and activation when opening the menu while the app is hidden, minimized, or closed.
- [ ] Confirm VoiceOver navigation in the main app at normal and minimum size.
- [ ] Verify native menu appearance and labels under the owner's actual system settings.

Automated UUID navigation, activation-generation fencing, hidden-window release, and menu refresh were exercised. Automated checks do not substitute for manual VoiceOver or physical keyboard acceptance.

## Remaining acceptance

Keep this PR in draft for independent review. The five tray screening limits remain the acceptance policy; short fixture measurements only establish the two latency screens above. Native Dark menu capture, manual keyboard and VoiceOver checks, matched tray CPU comparison, cumulative backend measurement including queue probes, and full tray-specific resource accounting remain outstanding. Slice 3 notification click-through remains separately scoped and unauthorized by this implementation PR.
