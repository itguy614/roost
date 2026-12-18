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

Ten menu refreshes all applied (p95 `14 ms`, maximum `14 ms`). A loaded persistent IPC client made 100 retained `event.get` calls (p50 `0.355 ms`, p95 `17.469 ms`, p99 `29.226 ms`). Ordinary status IPC p95 was `2.003 ms` in the no-GUI baseline, `0.221 ms` quiet, and `0.243 ms` noisy. The tray stream delivered 67 event frames covering 62 retained resource-threshold events, including 43 new during the noisy phase; it opened one shared event subscription, opened no hidden Metrics subscription, and the event subscription closed on GUI Quit. No Dashboard read or WebView bridge notification occurred after the window was hidden. The 2026-12-16 tray screen did not launch the notification helper or simulate Notification Center item clicks; helper CPU was not measured in that earlier screen. The separate matched helper/real-daemon measurement below includes helper CPU and leaves OS presentation as an open manual gate.

All-attributed WebKit accounting included WebContent, GPU and Networking PIDs. The PR #42 tray raw samples record aggregate WebKit CPU seconds and role PID labels, but no per-role CPU deltas. Therefore candidate per-role GPU, Networking and WebContent CPU splits are unsupported; PR #41 role-specific percentages are historical and are not reused as PR #42 measurements. Host and WebKit RSS/physical peaks and per-second aggregate samples are preserved in the linked raw evidence. Memory measurements are observations only: the owner-approved matched pre-tray GUI memory comparison remains deferred to Milestone 6 and no absolute tray memory ceiling is claimed. The harness emitted 12 menu-open refresh-request traces, 13 applied menu presentations, zero partial presentation errors, and reported a clean GUI quit (exit code 0). See [screen summary](ui/evidence/m5-notification-clickthrough/followup/tray-screen-2026-12-16.json) and [raw phase samples](ui/evidence/m5-notification-clickthrough/followup/tray-screen-2026-12-16.samples.jsonl).

### Matched helper and real-daemon resource screen — 2026-12-18

The focused paired screen ran the production `NotificationCore` `Delivery`, `RoostClient` and `StateFiles` source from `be5e57a4e09e1726af57af0abce343c1b17fcb7b` against a real Roost daemon and disposable Redis/Laravel fixtures. Both arms used 31 supervised workers, one scheduler, eight enabled Laravel 13.43 queue-probe projects (32 selectors each), and the same two resource-threshold alert episodes: one recovery and one controlled restart. Each arm ran for about 120 seconds after fixture warm-up; the first 12 seconds were quiet before the first event. Herd PHP 8.5.13 was used. A temporary separate-process harness exercised those production notification-core components with a deterministic authorized in-memory sink. It did not run the AppKit helper executable, its singleton lock/startup path, or `UNUserNotificationCenter`; no macOS notification was submitted and no OS permission state was changed.

| Arm | Daemon CPU | Reaped child CPU (including PHP/Herd) | Guardian CPU | Redis CPU | Test-helper CPU | Combined backend CPU including helper |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Matched baseline, helper off | 3.312 s | 7.143 s | 3.419 s | 0.149 s | 0 | `11.629%` |
| Candidate, helper on | 3.515 s | 7.124 s | 3.473 s | 0.151 s | 0.160 s | `11.959%` |

CPU percentages are one-core percentages over the measured interval. The baseline/candidate combined difference is `+0.330` percentage points. The candidate harness process itself used `0.133%` of one core averaged over 120.607 seconds; in its first quiet 12.147 seconds it used `0.094%`. The candidate daemon/worker/guardian/Redis subtotal was `11.826%` before adding harness CPU. These are one matched pair; the daemon subtotal difference includes run-to-run variation and is not attributed wholly to the helper. The candidate point estimate is `0.041` percentage points below the existing 12% combined-backend envelope, so this screen shows compliance for the measured workload but little measured headroom. Each arm completed 96 successful PHP queue-probe batches (12 per project); eight warm-up batches were excluded. All 256 queue selectors had no backend error at readiness and all 1,280 retained raw history rows had null failure reason. PHP usage files measured `6.752 s` baseline and `6.733 s` candidate CPU across the 96 timed probe processes; this is already included in the reaped-child CPU above and is not added again. All workers and the scheduler were running at completion; one worker restart was an intentional part of the matched alert scenario.

During the candidate interval, persistent local IPC `daemon.status` p95 was `0.776 ms` (baseline `0.645 ms`); the highest sampled ordinary IPC method p95 was `12.496 ms` candidate and `13.991 ms` baseline, below the 100 ms target. The test harness read 58 `event.history` pages in about 120 seconds, matching the existing helper's approximately two-second polling cadence. It received two event records, completed both, made four eligible policy reads (initial check and post-enrichment recheck for each), two `event.get` reads and 64 total hello requests derived from one hello per RPC. Both test-sink submissions completed; there were zero transport failures and at most one event lookup outstanding. No subscription/feed connection or additional polling loop was introduced; `event.get` was called once per eligible notification. The separately accepted tray-only screen remains the source for the owner-approved tray frontend CPU limits. This screen adds real-daemon notification-core costs to the cumulative backend observation; it does not measure GUI/WebKit CPU.

The final valid workload used a copied Laravel 13 bootstrap with the required exception-handler binding and PHP 8.5 SQLite constants, then asserted all 32 selectors were available in every project before starting measurements. Earlier temporary trials were invalid: one selected PHP 8.4 against a vendor tree requiring 8.5, another had an incomplete Laravel bootstrap, and an intermediate process sampler raced the deliberately retired guardian. They produced no valid matched results and are not included; the final sampler included reaped guardian usage in daemon child accounting and verified queue freshness before timing. The sanitized phase counters and per-RPC latency summaries are in [the helper/daemon screen JSON](ui/evidence/m5-notification-clickthrough/followup/helper-live-daemon-2026-12-18.json). The temporary authorized sink exercises the production event-history, policy and event-display IPC path but does not establish standalone helper launch/lock cost, Notification Center acceptance or visible delivery. Existing permission, item-click and banner checks remain open.

### Updated native screenshots

These are optimized native app window captures, not design mockups:

- [Resolved crash event, Light, normal size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-light-normal.png)
- [Resolved crash event, Dark, normal size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-dark-normal.png)
- [Resolved crash event, Light, minimum size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-light-minimum.png)
- [Resolved crash event, Dark, minimum size](ui/evidence/m5-notification-clickthrough/followup/event-resolved-dark-minimum.png)

### Remaining contract/release items

- The pinned Tauri deep-link API exposes parsed `Url` values. Following owner approval, the native contract validates the exact canonical serialized `Url` and applies the 512-byte UTF-8 cap at that earliest public API boundary. LaunchServices/Tauri may normalize original spelling and length before Roost receives it; rejection of original pre-normalization text is not guaranteed. The standalone helper continues strict validation of its raw route string. Permanent tests cover normalized uppercase scheme, dot-segment and overlong pre-normalized inputs, plus noncanonical and over-limit serialized values. Invalid canonical route shapes are rejected before any `event.get` request.
- Actual Notification Center item-click delivery, fresh Allow/Don't Allow, live permission revocation/restoration, OS acceptance/banner presentation, distribution signing/notarization, Intel/minimum macOS, launchd, physical sleep/wake, physical keyboard/focus and VoiceOver remain unverified release checks. The helper was not activated in the tray CPU screen. These remain distinct from the successful direct LaunchServices route tests.
- Preserve the known Issue #6 frontend test reliability observation and Issue #7 alert/database failures. No tests, resource budgets, deadlines, privacy boundaries, or notification requirements were weakened.

## Remaining acceptance

This is development-build verification on the current Apple Silicon/macOS host. Fresh Allow/Don't Allow choices, live System Settings permission revocation/restoration, OS acceptance and actual Notification Center delivery/banner presentation remain mandatory Milestone 6 acceptance checks. Distribution signing/notarization, Intel macOS, minimum macOS, launchd, physical sleep/wake, and manual VoiceOver checks remain open. The ad-hoc signature and this host's URL registration do not close those gates.

## Independent-review follow-up — 2026-12-18

The exact production implementation revision tested for this follow-up is `be5e57a4e09e1726af57af0abce343c1b17fcb7b`. The current paragraph is verification documentation only and does not alter that implementation.

### Crash report navigation and route boundary

- Crash report actions now carry the originating route revision. A completed exact report read is consumed once; a successful read removes the event modal while leaving the project's Diagnostics tab open. Missing, unsupported and offline outcomes consume the request but keep the resolved event summary and its status visible. Dismissal and newer activations invalidate the outstanding request; a late result cannot replace their state. Leaving the selected project consumes the request, so reentry cannot replay it. A fresh complete dashboard observation that no longer contains the project ends the checking state as unavailable. When the dashboard is already offline or incompatible at click time, the route shows that result without waiting for a project-detail mount. The unchecked state is the concise “Not checked.”
- Added app navigation-state tests for successful and missing reports, dismissal/new activation before completion, project leave/reentry and deleted-project reconciliation. These state transitions are the single-use request state used by `App.vue`.
- Owner approved the parsed native URL boundary. The native code validates `Url::as_str()` immediately after Tauri's public deep-link callback and applies the 512-byte limit there. Permanent tests verify LaunchServices/Tauri normalization of uppercase scheme, dot segments and an over-512-byte pre-normalized route, as well as rejection of noncanonical or over-limit serialized values. The raw helper route validator remains strict. This boundary does not claim rejection of original text that macOS/Tauri already normalized.
- Helper display fallback now uses `Process` when process kind is unknown; it uses `Scheduler` or `Worker` only when that kind is known, and retains a known worker profile name.

### Helper read-cost screening

The isolated `matchedQuietAndEligibleEnrichmentBurstCountsAndCpu` Swift test used one process, a deterministic authorized sink and a local Unix-socket daemon fixture. The same 32 crash events were delivered sequentially through the no-enrichment baseline path and the enriched candidate path; no real notification permission or Notification Center submission was simulated.

| Fixture phase | Client/helper estimated CPU | Fixture server thread CPU | IPC counts |
| --- | ---: | ---: | --- |
| No-enrichment baseline | 3.183 ms | 1.610 ms | 32 hello, 32 policy, 0 event.get |
| Enriched candidate | 8.061 ms | 4.387 ms | 96 hello, 64 policy, 32 event.get |

Candidate total client-plus-fixture CPU was 12.448 ms for 32 eligible events. `eventDisplay` p95 was 0.134 ms; policy IPC p95 was 0.123 ms. Only one event was being enriched at a time. The baseline/candidate comparison indicates the bounded per-event lookup cost in this local fixture; it is not an absolute CPU budget or a real-daemon saturation guarantee. A quiet helper has zero enrichment calls because no eligible delivery reaches this path. Existing 500 ms shared connect/hello/read deadline tests cover slow hello/read; missing/refused sockets, rejected capability and peer-close tests cover transport fallback. These failures return without a retained lookup task; enrichment remains sequential and introduces no persistent feed or timer. The helper's existing event-history polling and notification policy reads are unchanged. The earlier tray screen's loaded ordinary IPC p95 (0.243 ms) did not include an active helper. This deterministic fixture did not exercise unrelated status IPC against a real loaded daemon, so no new simultaneous real-daemon ordinary-IPC claim is made.

### Verification on the follow-up tree

- Focused frontend navigation and presentation tests: 23/23 passed, including mounted project-tab handoff and available/unavailable/unsupported/offline outcomes. Frontend lint, typecheck and production build passed. The full frontend suite, before the final focused test additions, reported 201 passed and one tracked Issue #6 failure: `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`. It failed at the existing bounded review-observation point; no assertion or timeout changed. The occurrence is recorded in [Issue #6](https://github.com/itguy614/roost/issues/6#issuecomment-7843179268).
- Swift helper suite: 24/24 passed, including the neutral fallback label, helper bounded-read burst, shared-deadline timeout and transport failure cases. The isolated optimized burst comparison passed independently. The existing Swift Testing/macOS 14 linker warning remains while tests target macOS 13.
- Desktop Rust suite: 56 passed, 6 existing environment-dependent tests ignored. Notification route subset: 12/12 passed. Desktop formatting and strict Clippy passed. Workspace formatting and strict Clippy passed.
- Optimized native app build passed; ad-hoc signature verification passed with `codesign --verify --deep --strict`. Final app executable SHA-256: `45ed875cee77dae57500958d6fb1a78d541556421db2f0fe2f88fd1ed24bd3de`. The standalone optimized helper also built and its disposable bundle signature verified. `Info.plist` includes the `roost` URL scheme. These are not distribution signatures. Production JS output is 677.97 kB minified / 213.08 kB gzip; the existing Vite chunk warning remains.
- Four-thread IPC target comparison and both alert test outcomes are recorded in [Issue #7](https://github.com/itguy614/roost/issues/7#issuecomment-7843066922). The fixed baseline passed both tests; the candidate run had one different worker-state observation, and no daemon source changed in this PR. The Issue #7 reliability gate stays open.

### Still open

Actual Notification Center item click, fresh Allow/Don't Allow, live permission revocation/restoration and visible banner presentation remain unverified. Manual physical keyboard/focus and VoiceOver remain open, as do distribution signing/notarization, Intel/minimum macOS, launchd and physical sleep/wake. The helper CPU screen used a deterministic sink and local socket fixture, not a fresh OS authorization test. All previous Issue #6/#7 and Milestone 6 gates remain active.
