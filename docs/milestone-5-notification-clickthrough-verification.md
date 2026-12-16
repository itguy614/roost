# Milestone 5.4 Slice 3 — Notification click-through verification

This slice adds navigation from a delivered notification to the retained event that created it. It does not change notification authorization, daemon event storage, lifecycle state, or delivery policy.

## Contract and implementation

- The standalone Swift helper adds a canonical `roost://event/<uuid>?lineage=<32-lowercase-hex>` URL to an accepted notification only after its receipt and attempt are durably journaled.
- The helper validates the URL again when the operator activates a notification. It opens the URL through macOS; it does not start the GUI directly or perform a daemon mutation.
- The Tauri app registers the `roost` scheme in the application bundle. Its Rust coordinator handles cold and warm activation, bounds active event lookups to one and retains only the latest pending route. A five-second lookup deadline and revision fencing prevent stale results from replacing the latest activation.
- The GUI revalidates the URL and uses only the read-only, lineage-fenced `event.get` capability. It shows a generic unavailable state when a valid event ID is not retained, distinguishes lineage change and older-daemon capability states, and offers navigation only when the current project is still present.
- The helper's optional display enrichment uses the typed event projection with a 500 ms deadline. Failure falls back to generic Project/Worker/Scheduler labels and does not delay or prevent delivery.
- The response/UI omit paths, environment values, queue names, arguments, credentials, event JSON, and logs. Opening or dismissing a route does not acknowledge an alert or change delivery state.

## Automated verification

- Rust workspace formatting, strict Clippy, and workspace tests passed. The daemon integration suite includes typed event lookup and compatibility coverage.
- Desktop Rust formatting and strict Clippy passed; 50 desktop tests passed and six environment-dependent daemon integration tests were ignored by their existing configuration.
- Frontend lint, typecheck, and production build passed. Focused Dashboard/native readiness and route tests passed (20/20); the PortableConfiguration file passed alone (19/19).
- The full frontend run reported 192 passed and one failure: `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`. This is the previously tracked intermittent scheduler-observation failure from Issue #6; the isolated file passed. No assertion or deadline was changed.
- The notification helper test script passed 13 tests. A Swift release build also completed.
- A 100-call retained `event.get` CLI+IPC sample on the disposable event fixture measured p95 4.008 ms (median 3.561 ms, max 4.321 ms), including CLI startup. This is a local fixture screen, not a loaded-system guarantee.
- The production frontend bundle is 674.91 kB minified (212.14 kB gzip). Vite continues to report the existing >500 kB chunk warning; its threshold was not changed.

## Native verification

On Apple Silicon macOS 26.6.2, the optimized Tauri app built from this change registered `roost` in `Info.plist`; `codesign --verify --deep --strict` passed for its ad-hoc development signature. The production binary hash from the final local build was `46bf82287243a030a4debfcceb94c2289c98b6438e3da9f6fe996a3dee30e58e`.

A disposable daemon contained one retained worker crash event. Cold LaunchServices activation resolved the event and showed its project/profile display names, worker slot, local timestamp, and presence of a crash report reference. A warm activation of the same canonical URL left the GUI PID unchanged (`9058`) and preserved the resolved route. The daemon continued running independently. Actual click activation from a Notification Center item was not demonstrated in this run.

Actual optimized native screenshots, visually inspected after capture:

- [Resolved event, Light](ui/evidence/m5-notification-clickthrough/event-resolved-light.png)
- [Resolved event, Dark](ui/evidence/m5-notification-clickthrough/event-resolved-dark.png)
- [Unavailable event, Dark](ui/evidence/m5-notification-clickthrough/event-unavailable-dark.png)

The separate [deep-link registration spike](spikes/m5-deep-link-registration.md) records cold and warm scheme delivery in a disposable app. It does not establish notification authorization or visible notification presentation.

## Independent review follow-up — 2026-12-16

The follow-up production source revision is `1b634e5026211b0f989a695c8dfb475743a49947`; the verification report is updated in a documentation-only follow-up commit. Optimized GUI executable SHA-256: `b2764d8716322c936ae9c0393967a472ea6840f87c0adba4b37e8a7cfdfeab81` (Apple Silicon macOS 26.6.2). The app's ad-hoc development signature verifies with `codesign --verify --deep --strict`; this is not distribution signing.

### Corrections and focused checks

- Settled notification routes are no longer cached across later activations. Only an identical in-flight loading activation or duplicate cold-start snapshot is coalesced. A new socket-fixture test drives the production `resolve()` path twice through IPC: the first `event.get` returns unavailable and the second returns the newly retained event. Exactly two `event.get` requests were observed. A/B/A latest-intent and one-active/one-pending behavior also remain covered.
- Notification activation now opens the route only for `UNNotificationDefaultActionIdentifier`; dismiss and other actions complete without navigation. Completion occurs once. The helper uses a single monotonic 500 ms deadline across socket connect, hello and event lookup, and delivery attempt accounting remains after freshness/policy revalidation. Slow hello, delayed hello plus read, refused/missing socket, rejected hello, and peer-close-during-read tests return through the generic fallback. Expiry and policy changes during enrichment do not charge or submit an attempt.
- Helper notification descriptions stay process-neutral when optional enrichment is unavailable. The desktop title identifies Worker versus Scheduler. Crash references are presented as unchecked until the exact scoped crash read completes; an explicit Open crash report action uses the retained project/report identity and existing read-only diagnostics path.
- Notification activation now shares the menu-bar reveal path (`unminimize`, show, visible-feed interest, focus). A cold route opened the event in the optimized bundle. A subsequent LaunchServices activation while minimized brought the same GUI PID (`47202`) back onscreen; WindowServer listed the main window as onscreen. The accessibility `AXMinimized` property remained stale in that observation, so visibility was confirmed from the actual window list and screenshot rather than that property.
- The minimum-window modal body is scrollable. Updated actual native captures show the report row after scrolling at 720 × 460 and at normal size in both appearances.

### Automated verification

- Desktop native tests: 54 passed, 6 existing environment-dependent tests ignored. The new fresh-IPC activation test passed; desktop strict Clippy and workspace formatting passed.
- Frontend: 197/197 tests passed on the final run; lint and typecheck passed. A prior full run in this follow-up reproduced the tracked Issue #6 PortableConfiguration scheduler-observation failure, then the complete suite passed without assertion or timeout changes.
- Notification helper: 22/22 tests passed, including the new action, connect/hello/read failure and shared-deadline cases. The helper's Swift Testing runner reports its existing macOS 13 minimum versus Testing.framework macOS 14 linker warning; tests ran on macOS 26.6.2.
- The full Rust workspace run completed with 43 daemon IPC tests passing and two known alert reliability failures: `simultaneous_breaches_record_both_and_charge_only_cpu` hit `database is locked (5)`, and `resource_episode_is_durable_and_manual_stop_cancels_further_restart` observed a worker in `Stopping`. These recur in the existing Issue #7 alert/database reliability investigation. Assertions and deadlines were unchanged.

### Matched tray/resource screen

The 2026-12-16 optimized comparison used the established 31-worker/one-scheduler fixture plus eight enabled Laravel queue-probe projects (32 selectors each). The no-GUI baseline and both tray phases each ran 300 seconds, with 240 PHP probes per phase. All 32 process identities remained unchanged. The same optimized app reported the following: quiet tray frontend CPU `0.121%` of one core; noisy resource-event tray frontend CPU `0.091%`; quiet tray daemon CPU `0.531%` versus `0.661%` in the matched no-GUI phase (−0.130 percentage points); noisy tray daemon CPU `0.624%`; peak combined backend CPU `7.646%`; daemon RSS peak `14.27 MiB`. These are below the owner-approved 1%, 2%, +0.5 percentage-point, 12% and 50 MB limits.

Against the accepted all-role PR #41 screen in [the menu-bar verification report](milestone-5-menubar-verification.md), the same fixture measured quiet/noisy combined frontend CPU at `0.124%`/`0.092%` and combined backend at `7.255%`/`7.556%`. This candidate measured `0.121%`/`0.091%` and `7.202%`/`7.542%`, respectively. The no-GUI combined-backend baseline was `7.679%` on the accepted PR #41 run and `7.646%` in this run. Thus the measured tray CPU does not show an increase for this fixture. The earlier PR #41 event.get p95 of `1.246 ms` included CLI startup; this run's `17.469 ms` p95 came from a persistent IPC connection, so the two latency values have different boundaries. Both remain below the 100 ms limit.

Ten menu refreshes all applied (p95 `14 ms`, maximum `14 ms`). A loaded persistent IPC client made 100 retained `event.get` calls (p50 `0.355 ms`, p95 `17.469 ms`, p99 `29.226 ms`). Ordinary status IPC p95 was `2.003 ms` in the no-GUI baseline, `0.221 ms` quiet, and `0.243 ms` noisy. The tray stream delivered 67 event frames covering 62 retained resource-threshold events, including 43 new during the noisy phase; it opened one shared event subscription, opened no hidden Metrics subscription, and the event subscription closed on GUI Quit. No Dashboard read or WebView bridge notification occurred after the window was hidden. The run did not launch the notification helper or simulate Notification Center item clicks; helper CPU is therefore not measured here, and visible OS delivery remains an open manual gate.

All-attributed WebKit accounting included WebContent, GPU and Networking PIDs. Host and WebKit RSS/physical peaks and per-second samples are preserved in the linked raw evidence. Memory measurements are observations only: the owner-approved matched pre-tray GUI memory comparison remains deferred to Milestone 6 and no absolute tray memory ceiling is claimed. The harness emitted 12 menu-open refresh-request traces, 13 applied menu presentations, zero partial presentation errors, and reported a clean GUI quit (exit code 0). See [screen summary](ui/evidence/m5-notification-clickthrough/followup/tray-screen-2026-12-16.json) and [raw phase samples](ui/evidence/m5-notification-clickthrough/followup/tray-screen-2026-12-16.samples.jsonl).

### Updated native screenshots

These are optimized native app window captures, not design mockups:

- [Resolved crash event, Light, normal size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-light-normal.png)
- [Resolved crash event, Dark, normal size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-dark-normal.png)
- [Resolved crash event, Light, minimum size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-light-minimum.png)
- [Resolved crash event, Dark, minimum size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-dark-minimum.png)

### Remaining contract/release items

- The pinned Tauri deep-link API exposes parsed `Url` values, and the native LaunchServices experiments confirmed that uppercase scheme, dot segments and pre-normalization overlength can be normalized before Roost receives the value. The proposed clarification—validate the canonical serialized `Url` at the earliest public API boundary and define the 512-byte limit there—has been posted for independent reviewer confirmation. The route contract wording has not been changed pending that confirmation. Invalid canonical route shapes remain rejected before any `event.get` request.
- Actual Notification Center item-click delivery, fresh Allow/Don't Allow, live permission revocation/restoration, OS acceptance/banner presentation, distribution signing/notarization, Intel/minimum macOS, launchd, physical sleep/wake, physical keyboard/focus and VoiceOver remain unverified release checks. The helper was not activated in the tray CPU screen. These remain distinct from the successful direct LaunchServices route tests.
- Preserve the known Issue #6 frontend test reliability observation and Issue #7 alert/database failures. No tests, resource budgets, deadlines, privacy boundaries, or notification requirements were weakened.

## Remaining acceptance

This is development-build verification on the current Apple Silicon/macOS host. Fresh Allow/Don't Allow choices, live System Settings permission revocation/restoration, OS acceptance and actual Notification Center delivery/banner presentation remain mandatory Milestone 6 acceptance checks. Distribution signing/notarization, Intel macOS, minimum macOS, launchd, physical sleep/wake, and manual VoiceOver checks remain open. The ad-hoc signature and this host's URL registration do not close those gates.
