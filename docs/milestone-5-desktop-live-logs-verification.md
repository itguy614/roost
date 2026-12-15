# Desktop live Logs verification

> **Historical PR #37 review status:** the source revisions and failed 20% incremental-RSS comparison below are preserved as reviewed. PR #37 and PR #38 are now merged. The owner-approved replacement resource policy and successful 3,600.02-second continuously active Logs campaign are documented below. The original Dashboard freshness interruption's initiating cause remains unknown. The separate [delivery follow-up](milestone-5-live-logs-delivery-verification.md) closes the short latency and reopen-catch-up checks; physical interaction and VoiceOver acceptance remain open.

The Logs pane follows a selected worker or scheduler transcript within the existing Diagnostics layout. The existing project, source and stream controls, Pause, Resume and Refresh remain available. Freshness and gaps use the existing status and warning regions. Output stays plain text. A snapshot-only daemon still uses the existing Diagnostics read coordinator and the existing bounded snapshot display.

The native window coordinator shares its notification ticket with the other Diagnostics interests. The log interest identifies the project, source and current view owner. It closes on Pause, hide, minimize, close and scope displacement. One explicitly requested read while paused leaves the view paused. A batch can combine up to four validated daemon frames, at most 128 records and 128 KiB of wire data. The native coordinator stages one batch and waits for the WebView application acknowledgement. A stuck acknowledgement releases the transport while keeping that pending batch eligible for recovery. The coordinator advances the numeric checkpoint, cursor and lineage only on application acknowledgement. Repeated acknowledgement is idempotent within the active generation.

The bounded WebView model keeps 128 rows and 64 KiB of UTF-8 output. It uses stable lineage and sequence keys, batches visible updates, and keeps the reading anchor while that row is retained. When the inspected row expires from the display, the pane reports it and shows the oldest available row. Current subscribers see explicit notices for discarded recent-start history, uncertain journal eviction, capture interruptions and daemon lineage replacement. Capture gaps retain their original stream, process, slot and generation. Each gap marker is displayed individually.

The native profiling fixture uses disposable state on arm64 macOS. The two modes use the same foreground project and an optimized native bundle, one GUI process per mode, 31 noisy workers and one scheduler. Each fixture process emits one 400-byte diagnostic line to each pipe every 250 ms. Queue probes are disabled in both modes. A test-only control socket in the measurement bundle drives navigation and captures end-of-phase state. The driver remains idle during measurement, and the production source contains no control socket. Each mode measures 30 seconds of Overview, five minutes of active Logs, 20 seconds each for Pause, minimized window, reopening and return to Overview, and 40 seconds for repeated Logs entry. Each periodic IPC sample verifies all worker and scheduler instance identities and generations.

The memory comparison uses peak WebKit RSS during active Logs minus the same mode’s Overview peak. Delivery totals count acknowledged records. A view’s displayed total counts rows retained in the rendered excerpt at observation time. This keeps journal admissions, capture omissions, applied records and bounded display eviction independently visible.

## Historical verification results (superseded by the final follow-up below)

The final optimized native build was measured on Apple Silicon macOS 26.6.2. The fixture used 31 worker processes and one scheduler, with queue probes disabled. Each worker emitted a 400-byte line to stdout and stderr every 250 ms. This stresses long wrapped output; it is not a claim that ordinary Laravel queue workers emit at this rate. The worker executable was a Rust output fixture, not a PHP queue worker, so the run validates rendering, attribution, cursor continuity and retention behavior rather than Laravel job execution. No user project or queue was used.

The same fixture, phase durations, one-GUI-process-per-run setup and process-identity assertions were used for the snapshot and live modes. The test driver was idle during each measurement phase. It was compiled only into a disposable profiling checkout and is absent from the production source and bundle. Every one-second daemon status sample verified the same 32 worker/scheduler identities and generations.

| Mode and phase | Daemon CPU | Daemon + guardians | GUI host CPU | WebKit CPU | Peak WebKit RSS | Ordinary IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Snapshot Overview | 1.59% | 3.90% | 0.11% | 0.42% | 82.36 MiB | 4.90 ms |
| Snapshot Logs, active | 1.74% | 4.06% | 0.23% | 1.01% | 170.30 MiB | 5.45 ms |
| Snapshot Logs, paused | 1.63% | 3.74% | 0.09% | 0.46% | 172.77 MiB | 5.92 ms |
| Snapshot hidden | 1.44% | 3.68% | 0.04% | 0.25% | 173.53 MiB | 4.78 ms |
| Snapshot reopened | 1.59% | 3.85% | 0.29% | 0.50% | 190.75 MiB | 4.72 ms |
| Snapshot repeated entry | 1.60% | 3.78% | 0.23% | 0.94% | 229.55 MiB | 6.10 ms |
| Live Overview | 1.99% | 4.88% | 0.12% | 0.51% | 84.42 MiB | 6.95 ms |
| Live Logs, active | 1.67% | 4.06% | 3.47% | 11.92% | 820.36 MiB | 6.78 ms |
| Live Logs, paused | 2.14% | 5.04% | 0.13% | 0.66% | 820.52 MiB | 7.78 ms |
| Live hidden | 1.99% | 4.95% | 0.08% | 0.12% | 820.86 MiB | 7.52 ms |
| Live reopened | 2.66% | 5.05% | 2.72% | 8.72% | 821.06 MiB | 6.05 ms |
| Live repeated entry | 1.75% | 4.18% | 3.50% | 12.09% | 822.94 MiB | 7.02 ms |

The 20% incremental WebKit RSS target is **not met**. Snapshot Logs added 87.94 MiB over its Overview peak in the active phase and 147.19 MiB at repeated entry. Live Logs added 735.94 MiB in the active phase and 738.52 MiB at repeated entry. The live run therefore did not reduce incremental peak RSS; its measured peak was substantially higher. An earlier 100 ms render-coalescing pass peaked at 509.88 MiB on the same fixture. A 200 ms coalescing interval and allocation-free UTF-8 byte counting were then tested; the final sustained pass still peaked at 822.94 MiB. The coalescing interval limits presentation updates to five per second without dropping records or changing the 128-row/64 KiB excerpt, but it did not solve the memory issue.

`vmmap` after the sustained live phase reported a current physical footprint of 123.9 MiB and a peak physical footprint of 518.5 MiB. It also reported 570.2 MiB resident in the `MALLOC_SMALL (empty)` region and 201.0 MiB resident in `WebKit Malloc`; these VM-region figures are not additive physical-memory totals. The `ps` WebKit RSS peak was 822.94 MiB. The peak was nearly flat across the 40-second repeat phase (822.94 MiB versus 820.36 MiB active), which suggests reuse after the initial allocation surge in this run, but does not prove a leak-free long-term ceiling. The RSS and physical-footprint gap, and the allocations behind it, remain unexplained. Keep the PR in review and continue the retention/rendering-path investigation in Milestone 6 Issue #7.

The backend accepted 115,584 journal summaries with zero ingress omissions and zero pipe/exit interruptions. It evicted 111,488 and retained 4,096 summaries (1,699,840 bytes of text; 2,158,592 allocated bytes). The measured admission rate was 249.3 summaries/second, giving an observed retained duration of about 16.4 seconds at this stress rate. This is not representative of a typical project’s output rate. During the live run the desktop applied 72,438 records in the active phase, 7,828 after reopening, and 9,678 on repeated entry; the rendered excerpt remained at 128 rows. Across the run the daemon emitted 3,553 coalesced bridge notifications. The source and screenshot fixture produced no capture omissions or interruptions. The initial notice correctly disclosed that earlier retained output was omitted, and later notices identified journal expiry. All 32 worker/scheduler identities and generations stayed unchanged.

Native screenshots were captured from the optimized app in light and dark appearances, at the normal and 720 × 460 pt minimum window sizes. The light set also includes Pause and reopen states. The output is rendered as text and shows stream, worker profile, slot, generation and local timestamp. The repository-owner still needs to perform manual VoiceOver verification; these screenshots and frontend tests do not claim that gate is complete.

| Screenshot | | Screenshot | |
| --- | --- | --- | --- |
| ![Live Logs, light appearance](ui/evidence/m5-live-logs/light-active.png) | [Open full-size](ui/evidence/m5-live-logs/light-active.png) | ![Live Logs, dark appearance](ui/evidence/m5-live-logs/dark-active.png) | [Open full-size](ui/evidence/m5-live-logs/dark-active.png) |
| ![Paused Logs, light appearance](ui/evidence/m5-live-logs/light-paused.png) | [Open full-size](ui/evidence/m5-live-logs/light-paused.png) | ![Reopened Logs, light appearance](ui/evidence/m5-live-logs/light-reopened.png) | [Open full-size](ui/evidence/m5-live-logs/light-reopened.png) |
| ![Minimum-size Logs, light appearance](ui/evidence/m5-live-logs/light-minimum.png) | [Open full-size](ui/evidence/m5-live-logs/light-minimum.png) | ![Minimum-size Logs, dark appearance](ui/evidence/m5-live-logs/dark-minimum.png) | [Open full-size](ui/evidence/m5-live-logs/dark-minimum.png) |

## Automated checks

- `cargo test --workspace`: passed.
- `cargo test` in `apps/desktop/src-tauri`: 22 passed, six ignored integration tests requiring external daemon/worker executables.
- `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- `cargo clippy --all-targets -- -D warnings` in the desktop manifest: passed.
- Rust formatting checks for both manifests: passed.
- Targeted live Logs and Diagnostics frontend tests: 23 passed, including UTF-8 byte accounting, 200 ms coalescing without record loss, pause/refresh/scope behavior, and keyboard focus/accessible naming of the transcript pane.
- `npm run lint`, `npm run typecheck` and optimized `npm run tauri -- build --bundles app`: passed. Vite reports the existing 667.37 kB main JavaScript chunk warning; no chunk threshold was raised.
- The full frontend suite reported 161 passed and one failure: `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`. Running that test file alone reproduced the same failure at line 277. This is the existing Portable Configuration test-reliability investigation in Issue #6; no assertion or timeout was changed.
- `codesign --force --deep --sign -` followed by `codesign --verify --deep --strict` on the optimized native bundle: passed (ad hoc development signature).

This work was tested on Apple Silicon macOS only. It does not close Intel, minimum-macOS, physical sleep/wake, launchd, notarization, VoiceOver, or Milestone 6 release gates.

## PR #37 review follow-up — profiling and focused corrections

Profiling used temporary instrumented builds under `/private/tmp/roost-live-lab`; no profiling modes or measurement hooks were added to the production source. The fixture used one GUI process, 31 workers plus one scheduler, and 400-byte stdout/stderr rows. The fixture was synthetic and emitted about 245 summaries/second. `performance.memory` is unavailable in this WebKit build.

| Diagnostic variant, 25 seconds | WebKit CPU | WebKit peak RSS | What it isolates |
| --- | ---: | ---: | --- |
| Native feed, no WebView delivery | 0.53% | 86.0 MiB | Journal/feed work only; zero delivered batches by design |
| Bridge and JS model, transcript DOM suppressed | 2.58% | 103.27 MiB | 196 notifications, 194 acknowledgements, 5.11 MB serialized drain payload; 6,138 applied records; excerpt application took about 6 ms total |
| DOM rendering, anchor geometry bypassed | 9.53% | 331.98 MiB | 1,245 DOM nodes with the bounded 128-row transcript |
| Full DOM and scroll-anchor path | 10.72% | 227.38 MiB | DOM plus anchor/scroll processing; RSS is allocator-sensitive and not monotonic between short runs |
| Fast trial: cached formatter, `v-memo`, and lost-anchor scan skip | 10.04% | 146.23 MiB | 13,680 formatting calls; cached formatting took 28 ms versus 915 ms in the uncached comparison; incremental RSS was 64.90 MiB over its 81.33 MiB Overview peak |

The separation identifies rendered DOM work as the largest CPU and RSS contributor; bridge serialization and excerpt processing are comparatively small. Uncached `toLocaleTimeString()` work was a material avoidable CPU cost. A `v-memo` trial did not show a reliable benefit because the rolling excerpt shifts row indices as entries are evicted; it was not retained. The 25-second combined fast-variant result is below the 70.35 MiB comparison target, but the combined changes prevent assigning that RSS reduction to one correction, and the measurement is not acceptance evidence.

Memory tools show why RSS cannot be read as live JavaScript object size. In the full variant, `heap -H` estimated about 70 MiB of live malloc objects. `vmmap` showed an 87 MiB `MALLOC_SMALL (empty)` region with 75.2 MiB resident and a 192 MiB virtual `WebKit Malloc` region with 80.3 MiB resident; the malloc zone reported 45.9 MiB allocated and 2.7 MiB fragmentation. Physical footprint at that sample was 118.6 MiB current and 191.8 MiB peak. These are different allocator/VM views, not additive totals. They support allocator-reserved memory and reuse as contributors, but do not establish a long-term memory ceiling.

The corrected bottom-follow path records explicit wheel, pointer and scroll-key intent instead of querying scroll geometry on every batch. A user action updates whether the pane is at the bottom. After a live render, a single final `scrollHeight` read sets the bottom position; a revision check cancels that write if the operator scrolls during the render. Reading-anchor geometry remains only on the non-bottom path, and repeated geometry scans stop after the inspected row is lost. The lost-anchor notice clears after the operator moves to a new nonzero position or returns to the bottom. A four-second optimized native smoke confirmed `scrollTop == scrollMax`, 128 displayed rows, and 936 applied output records. This short smoke is not a substitute for the requested sustained run.

Local timestamp strings are now formatted once when each row enters the bounded model and reused by Vue. This avoids constructing an `Intl.DateTimeFormat` for every render while preserving local-time display. The existing row and byte limits, every admitted capture-gap row, process attribution and scroll-anchor presentation are retained. Connection health and transcript continuity now render separately, so a disconnect does not hide a retention or lineage notice.

An omission-producing daemon trial used 30 noisy workers and one quiet worker, with a separate scheduler. Over 20 seconds it delivered 23,572 output records and 11,786 distinct capture-gap records. Those gap records carried 24,420 omitted summaries with their original profile, slot, generation and stream attribution. The daemon counted 29,836 ingress omissions overall; early journal eviction accounts for the difference between total capture loss and loss represented in the delivered excerpt. There were no pipe/exit interruptions, the quiet worker and scheduler each emitted visible heartbeat output, all process identities and generations remained unchanged, combined backend CPU was 5.77%, peak daemon RSS was 15.44 MiB and ordinary IPC p95 was 7.11 ms. No gap rows were merged. Frontend tests verify adjacent gaps keep separate counts and attribution.

The candidate frontend suite passed 169 tests. The scheduler-observation review failure was compared with `master`: the candidate passed the full suite; the base full suite reproduced `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed` once (1 failure / 152 tests), while a separate isolated base/candidate run passed that file on both revisions. This remains the intermittent Issue #6 test-reliability investigation; no assertion, deadline or timeout was changed.

### Earlier open items (status superseded below)

The initial attempt to run the corrected optimized bundle did not complete the full sequence: a temporary runner error interrupted live-mode sampling during WebKit renderer turnover. Those partial live measurements and the prior four-second smoke are historical only and are not used as final acceptance evidence. The full corrected runs are documented below.

The earlier disposable Laravel fixture attempt was invalid and is retained only as historical context. A corrected isolated Laravel/Herd fixture and its limits are documented below.

Native follow-up screenshots from the short run (light and dark, normal and minimum window sizes):

| Appearance | Normal | Minimum window |
| --- | --- | --- |
| Light | ![Live Logs follow-up, light](ui/evidence/m5-live-logs/review-followup-light.png) | ![Live Logs follow-up, light minimum](ui/evidence/m5-live-logs/review-followup-light-minimum.png) |
| Dark | ![Live Logs follow-up, dark](ui/evidence/m5-live-logs/review-followup-dark.png) | ![Live Logs follow-up, dark minimum](ui/evidence/m5-live-logs/review-followup-dark-minimum.png) |

## Final verification follow-up — production revision `582aeeddcb2a925b8ae4cb0cf1453cfabb5038cf`

The disposable native measurement harness was corrected to wait for daemon connection, project selection, negotiated capabilities and 128 populated output rows before a timed phase. It performs an unmeasured output preflight, returns to Overview, then measures. The timed driver remains idle. Both complete sequences used the same optimized native build, app fixture, 31 noisy workers plus one scheduler, 400-byte stdout and stderr rows per worker every 250 ms, queue probes disabled, 128-row/64 KiB excerpt, and per-sample verification of all 32 worker/scheduler identities and generations. Snapshot and live were separate runs of the same harness; a temporary WebKit PID sampling error interrupted the first combined live attempt, which was discarded. The subsequent live-only sequence completed every phase. No interrupted-run samples are included in the results below.

| Mode and phase | Daemon CPU | Backend CPU (daemon + guardians) | GUI host CPU | WebKit CPU | Peak daemon RSS | Peak host RSS | Peak WebKit RSS | IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Snapshot Overview, 30 s | 2.01% | 4.78% | 0.14% | 0.59% | 18.63 MiB | 105.27 MiB | 88.98 MiB | 6.06 ms |
| Snapshot Logs active, 300 s | 2.20% | 5.01% | 0.30% | 0.82% | 23.63 MiB | 109.80 MiB | 143.73 MiB | 6.86 ms |
| Snapshot paused, 20 s | 2.07% | 4.86% | 0.33% | 0.58% | 23.66 MiB | 119.81 MiB | 144.42 MiB | 6.73 ms |
| Snapshot hidden, 20 s | 1.81% | 4.96% | 0.14% | 0.33% | 23.64 MiB | 120.03 MiB | 144.39 MiB | 6.51 ms |
| Snapshot reopened, 20 s | 2.10% | 5.14% | 0.35% | 0.50% | 23.67 MiB | 120.16 MiB | 144.25 MiB | 8.70 ms |
| Snapshot repeat, 40 s | 2.29% | 5.54% | 0.34% | 0.76% | 23.67 MiB | 120.08 MiB | 144.64 MiB | 7.44 ms |
| Live Overview, 30 s | 2.05% | 5.25% | 0.13% | 0.60% | 16.56 MiB | 103.88 MiB | 90.61 MiB | 6.18 ms |
| Live Logs active, 300 s | 1.73% | 4.19% | 3.69% | 10.01% | 16.84 MiB | 104.14 MiB | 183.41 MiB | 7.19 ms |
| Live paused, 20 s | 2.00% | 4.80% | 0.14% | 0.55% | 16.89 MiB | 104.13 MiB | 184.16 MiB | 6.99 ms |
| Live hidden, 20 s | 1.97% | 4.91% | 0.06% | 0.30% | 16.91 MiB | 104.39 MiB | 185.41 MiB | 7.70 ms |
| Live reopened, 20 s | 3.06% | 5.48% | 2.70% | 7.74% | 17.13 MiB | 109.30 MiB | 185.42 MiB | 6.17 ms |
| Live repeat, 40 s | 1.77% | 4.19% | 3.73% | 9.92% | 17.33 MiB | 109.41 MiB | 191.73 MiB | 6.54 ms |

### Memory gate and delivery counts

Using each run's Overview peak, snapshot active Logs added **54.75 MiB** (143.73 − 88.98); live active Logs added **92.80 MiB** (183.41 − 90.61). The 20% reduction requirement would allow at most **43.80 MiB** live increment (80% of snapshot). Live therefore **misses the approved target by 49.0 MiB** and is 69% higher than snapshot incremental RSS. Repeated-entry increments were 55.66 MiB snapshot and 101.13 MiB live. The target remains a current PR acceptance blocker; earlier 822 MiB RSS results are historical and are not the final build's result.

During the five-minute live phase the coordinator issued 2,925 bridge notifications and feed drains, with at most one outstanding notification. Drains carried 53,316,201 bytes; the client applied 72,538 output records; 128 rows remained displayed. During Pause there were zero notifications. The hidden interval had one already in-flight 105-byte drain and one outstanding ticket; the reopened interval had 127 notifications, 128 drains and 4,032 applied rows. Repeated entry had 400 notifications/drains, 7,122,372 bytes and 9,670 applied records. Snapshot mode used legacy reads and had no feed notifications. These counts are per-phase where listed; the native model remains capped at 128 displayed rows.

The worker fixture admitted 116,030 summaries during the live run, with zero ingress omissions and zero pipe/exit interruptions. At shutdown the bounded journal reported 4,096 retained summaries (1,699,840 text bytes; 2,158,592 allocated bytes) and 111,934 evictions. At this fixture's high output rate, retained history was about 16 seconds; this is stress-fixture duration, not a typical Laravel estimate. Every process and scheduler identity/generation stayed unchanged. A post-repeat `vmmap` sample reported current physical footprint 119.4 MiB and peak physical footprint 167.6 MiB. In that sample, `WebKit Malloc` was 224 MiB virtual / 149.6 MiB resident / 41.4 MiB dirty; `MALLOC_SMALL` was 19.6 MiB and its empty region 12.4 MiB. These allocator/VM regions are different accounting views and are not additive to `ps` RSS. Peak WebKit RSS remained 191.73 MiB. The 40-second repeat phase rose 8.33 MiB above the active peak; this short observation does not establish a long-term memory ceiling.

The matching temporary 500 ms presentation-coalescing variant reduced WebKit CPU but peaked at 189.56 MiB during active Logs (99.17 MiB above its 90.39 MiB baseline) and 195.92 MiB on repeat. It did not meet the memory target and was worse on RSS than the final 200 ms implementation. A temporary CSS `content-visibility` variant reduced a short-run RSS sample but changed `scrollHeight`/bottom geometry and produced a 51.70 MiB repeated incremental peak; it was rejected. Neither diagnostic variant is in production. No further speculative production change was made. The existing isolation evidence points to DOM rendering as the dominant measured cost; a bounded visible-row rendering experiment would be a material rendering architecture change and needs review before implementation.

### Laravel/Herd output and native interaction

The corrected isolated fixture is based on the known-working Rendville Laravel project configuration, copied to `/private/tmp/roost-pr37-laravel-valid` with its actual Laravel 13.43 vendor tree and queue/database configuration. It uses a disposable SQLite database, the Herd PHP 8.5.13 executable, and no user credentials or application data. Minimal providers/routes replaced the original application boot path; thus this verifies actual Laravel queue worker and scheduler commands, not the full Rendville application. Direct `artisan about`, migration, queue enqueue/worker `--once`, and `schedule:run` worked. The scheduler callback emitted its marker under direct `schedule:run`.

Under Roost, the worker printed `ROOST_LARAVEL_WORKER supervised-worker-20261210-a`; Laravel reported `App\\Jobs\\RoostOutputProbe ... 1.00ms DONE`. Its output was attributed to the configured profile, slot 1 and generation 1. A single `1 summaries omitted at capture` notice was displayed accurately. Under `schedule:work`, Laravel output showed `INFO Running scheduled tasks` and `... DONE` at each minute; the custom callback marker was not visible in the captured transcript. The direct scheduler command confirms the callback itself works, but Roost capture of that callback marker remains unverified. Scheduler output and 15 transcript rows remained available for at least 3m32s in this low-volume run; this is a minimum observed retention interval, not a measured expiration boundary. The screenshot below is from the actual optimized native app:

![Laravel worker output in native Logs view](ui/evidence/m5-live-logs/laravel-live-output.png)

Native keyboard interaction was checked using Page Up and Page Down posted to the running app: Page Up moved the focused transcript from its bottom to the top; Page Down returned it to the bottom. Pause, manual Refresh while paused, Resume, hide/minimize, reopen and return to Overview were exercised by the native acceptance harness. The Laravel transcript had only three short rows and no scrollbar. Consequently trackpad momentum, scrollbar dragging, and scrolling older content while new output arrives were not validated in this fixture. VoiceOver remains unverified. No simulated wheel event is represented as native interaction evidence.

### Failed trials and final disposition

The initial combined run failed during a transient `proc_pid_rusage: Operation not permitted` while WebKit renderer processes were turning over. The sampler was corrected to sample WebKit processes independently; the later complete live sequence above is the accepted measurement. The temporary 500 ms and `content-visibility` variants are reported only as rejected diagnostics. The earlier invalid Laravel fixture, which exited 255 when directly invoked, is not acceptance evidence; it is superseded by the valid isolated fixture described above.

Final affected checks were rerun against the exact production revision listed above (the pushed follow-up commit changes only this report and the screenshot):

- `cargo fmt --all -- --check`, workspace strict Clippy, and `cargo test --workspace`: passed.
- Desktop Tauri formatting, strict Clippy, and tests: passed; 22 passed and 6 external-daemon/worker tests ignored.
- Frontend full suite: 167 passed, 2 failed. The isolated `PortableConfiguration.test.ts` run reproduced both failures: `keeps a review blocked when profile observations disappear until a fresh review is made` and `requires a fresh review after a scheduler observation is changed`. No assertions or deadlines were altered. Retain these in the existing Issue #6 investigation.
- Frontend lint and typecheck: passed. Production Vite build: passed with the existing 667.37 kB main-chunk warning.
- The optimized signed native application used for the resource sequence and Laravel capture was built from the production revision. The previously recorded signature verification remains the signature evidence for this bundle.

No source changes were made during final measurement. The memory gate is still unmet, the callback marker and some interactive scroll cases remain open, and the PR must remain draft for independent review. Existing Issue #6 and #7 reliability/resource investigations and all platform/VoiceOver release gates remain open.

## Ownership-attributed acceptance run and focused corrections — source commit `0279cf2893ff3e3edea60250a2cb27d30956aaec`

This is the current matched acceptance run. It supersedes earlier measurements whose Snapshot and Live WebKit process sets were selected by process appearance rather than verified Roost ownership. No daemon, journal, capture, excerpt-size, or output-policy change was made for this run. The source changes in this review are limited to the virtual viewport, Diagnostics scroll/anchor handling, and atomic validation of the live-log attribution dictionary before excerpt mutation or acknowledgement.

### Process attribution and limitations

On this Apple Silicon macOS 26.6.2 host, the disposable sampler used the private `responsibility_get_pid_responsible_for_pid` API to associate each WebKit WebContent PID with the responsible Roost app PID. A short controlled Snapshot and Live check validated the association. During the full run, each one-second renderer sample was attributed independently; every sampled renderer was owned by the active Roost app, and both full-run modes used one renderer. The sampler included renderer changes and overlaps rather than choosing a renderer by start time or launchd parent. Raw per-PID resident and physical-footprint samples are in [the full JSONL](ui/evidence/m5-live-logs/ownership-aware-full-measurements.jsonl); phase summaries and method metadata are in [the acceptance JSON](ui/evidence/m5-live-logs/ownership-aware-acceptance.json).

This private API is unsupported and was validated only on this host and OS. It provides a credible app-attribution method for this experiment, not a portable or production ownership contract. `xcrun xctrace` was unavailable because Xcode was not installed, and `launchctl procinfo` required privileges unavailable to the run. A separate `MallocStackLogging=lite` attempt did not yield allocation backtraces for WebKit: `heap` reported an untyped non-object allocation bucket and explicitly noted that backtrace-derived types require a process using MallocStackLogging. MallocStackLogging also adds measurement overhead, so those runs are diagnostic only and excluded from resource results.

### Matched workload and result

Snapshot and Live each used one optimized native app, one daemon, 31 noisy workers and one scheduler. Each worker emitted 400-byte records on stdout and stderr every 250 ms. Queue probes were disabled. The measured order was 30-second Overview, five-minute active Logs, 20-second Pause, 20-second hidden, 20-second reopen, 20-second Overview return, and 40-second repeated Logs entry. A test-only control channel existed only in the disposable measurement build. The driver did not interact during measured phases. Every periodic daemon status check verified all 32 process identities and generations.

CPU is percentage of one logical core. RSS and physical footprint are peaks among renderers attributed to the app, summed when more than one renderer was simultaneously responsible. Ordinary IPC p95 is sampled during that phase.

| Mode and phase | Backend CPU (daemon + guardians) | GUI host CPU | WebKit CPU | Peak daemon RSS | Peak host RSS | App-attributed WebKit RSS | App-attributed WebKit physical footprint | IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Snapshot Overview, 30 s | 4.76% | 0.13% | 0.50% | 18.19 MiB | 110.70 MiB | 92.09 MiB | 117.56 MiB | 8.06 ms |
| Snapshot Logs active, 300 s | 4.98% | 0.30% | 0.69% | 25.45 MiB | 120.06 MiB | 137.52 MiB | 171.22 MiB | 7.02 ms |
| Snapshot Pause, 20 s | 5.03% | 0.10% | 0.35% | 25.48 MiB | 120.03 MiB | 137.64 MiB | 142.50 MiB | 10.94 ms |
| Snapshot hidden, 20 s | 4.94% | 0.07% | 0.30% | 25.48 MiB | 120.31 MiB | 137.81 MiB | 135.63 MiB | 7.76 ms |
| Snapshot reopened, 20 s | 4.99% | 0.25% | 0.35% | 25.48 MiB | 120.34 MiB | 137.63 MiB | 131.25 MiB | 7.12 ms |
| Snapshot Overview return, 20 s | 5.02% | 0.15% | 0.50% | 25.48 MiB | 120.27 MiB | 137.84 MiB | 122.77 MiB | 6.80 ms |
| Snapshot repeat, 40 s | 4.90% | 0.28% | 0.80% | 25.53 MiB | 120.28 MiB | 138.77 MiB | 128.78 MiB | 7.33 ms |
| Live Overview, 30 s | 4.93% | 0.13% | 0.50% | 25.64 MiB | 109.06 MiB | 91.98 MiB | 155.44 MiB | 6.48 ms |
| Live Logs active, 300 s | 4.48% | 4.28% | 6.22% | 25.70 MiB | 110.98 MiB | 183.77 MiB | 182.39 MiB | 7.08 ms |
| Live Pause, 20 s | 5.05% | 0.18% | 0.55% | 25.69 MiB | 111.02 MiB | 186.66 MiB | 141.61 MiB | 7.32 ms |
| Live hidden, 20 s | 4.36% | 0.06% | 0.30% | 25.69 MiB | 111.28 MiB | 187.88 MiB | 114.92 MiB | 6.00 ms |
| Live reopened, 20 s | 4.16% | 4.13% | 5.00% | 25.69 MiB | 111.47 MiB | 188.20 MiB | 151.17 MiB | 4.98 ms |
| Live Overview return, 20 s | 4.09% | 0.18% | 0.50% | 25.67 MiB | 111.36 MiB | 188.20 MiB | 124.53 MiB | 13.13 ms |
| Live repeat, 40 s | 4.73% | 0.61% | 0.95% | 25.66 MiB | 111.14 MiB | 188.23 MiB | 141.13 MiB | 7.41 ms |

Snapshot active RSS increment was 45.42 MiB over its Overview peak. Live active increment was 91.78 MiB. The permitted Live increment at the 20% reduction target is at most 36.34 MiB (`45.42 × 0.8`), so the target is decisively **not met**. The repeat increments are 46.67 MiB Snapshot and 96.25 MiB Live. Do not interpret the result as a pass or close the feature memory blocker.

RSS and physical footprint do not move together. Live active physical-footprint peak (182.39 MiB) was only 11.17 MiB above Snapshot active (171.22 MiB), while the RSS increment was 46.36 MiB larger. `vmmap` at phase ends showed Live `WebKit Malloc` resident capacity expanding substantially while dirty memory increased much less; `heap` zone summaries showed allocated-object estimates increasing by about 11.9 MiB from Live Overview to active, versus about 36.8 MiB for Snapshot. These tools use different accounting and are not additive. They suggest allocator-reserved/reusable pages contribute to RSS, but do not establish their precise owner or long-term retention. The stack-logging trial did not identify allocation call sites. The five-minute rise and 40-second near-flat repeat phase do not establish a memory ceiling or absence of a leak.

During active Live Logs, frontend host plus WebKit CPU averaged 10.50% of one core (4.28% + 6.22%), compared with 1.19% for Snapshot (0.30% + 0.69%). The virtualization reduced mounted transcript rows to 6 at phase end and total DOM nodes to 517, versus 128 snapshot rows and approximately 1,236 nodes; it did not meet memory acceptance. Across Live active, 73,378 records were applied over 43,320,248 feed bytes with 2,999 bridge notifications/drains and a maximum of one outstanding notification. Reopen applied 8,754 records over 4,982,560 bytes; repeated entry applied 1,292 over 763,097 bytes. No capture omissions were reported in this fixture. All 32 process identities and generations remained unchanged. The final repeat phase reported a disconnected feed status; the harness still verified lifecycle identities, but feed recovery during this late phase is an anomaly and should not be counted as successful live delivery.

One separate ten-second Show All observation displayed the retained 128 rows and approximately 1,248 DOM nodes. It is an explicit higher-resource mode and is not substituted for the virtualized default acceptance workload. The same workload and excerpt policy were preserved; no records were dropped to achieve the DOM count.

### Focused source corrections and automated verification

- Show All now captures a logical row key and pixel offset from actual DOM order. With prior eviction and incoming records, a surviving anchor is preserved; the lost-anchor notice is only raised when the previously inspected row is truly absent.
- Deferred anchor and bottom corrections carry operator-intent, scope and correction revisions. New scrolling, scope changes, presentation transitions and view exit invalidate stale corrections.
- Switching between compact and Show All captures the row anchor and offset (or preserves bottom-follow), then restores after the presentation update. Pause remains independent.
- A log batch validates every sequence and attribution dictionary reference before applying any row, lineage change or checkpoint and before sending an application acknowledgement. Invalid references fault without partial application; replay of the valid batch remains safe.
- Frontend targeted viewport/Diagnostics/live-log tests: 41 passed. Frontend lint, typecheck and production Vite build passed (existing 667.39 kB main-chunk warning retained). Optimized Tauri app bundle built from the working tree; ad-hoc code signature verification passed.
- Workspace format, strict Clippy and tests passed in the focused follow-up. Desktop Rust format, strict Clippy and tests passed (23 passed, six ignored external daemon/worker tests).
- Full frontend suite: an initial run reported 180 passed and one failed in the existing Issue #6 test `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`; the immediate full rerun passed all 181 tests. Keep the intermittent test failure tracked; no assertions or deadlines were changed.
- Native automated state transitions covered Pause, Show All, Refresh, Resume, hidden/reopen, project scope changes and output arrival. Manual trackpad momentum, physical scrollbar dragging, scrolling older output while live records arrive, real clipboard copy/paste, and VoiceOver remain **unverified**. Keyboard input and focus have prior harness evidence, but do not treat that as verification of these untested physical interactions.

### Allocation diagnostic disposition and next action

`MallocStackLogging=lite` was tried only as a short diagnostic. The WebKit `heap` report showed an untyped non-object bucket rather than allocation backtraces; the tool notes that backtrace-derived types require the target process to use MallocStackLogging. The variable was applied to the disposable harness process tree and generated warnings in helper processes, but propagation into WebKit was not proven. Results are excluded from the benchmark because stack logging also alters allocation and footprint. The present evidence cannot explain the dominant WebKit RSS growth well enough to justify another production optimization.

The approved viewport architecture remains valid, but the memory gate remains open. Next investigation should use a supported Instruments/WebKit allocation capture in an isolated macOS session (or another independently reviewed app-ownership mechanism) to distinguish retained WebKit allocations from allocator-reserved pages before another production change or sustained benchmark. This host has no Xcode Instruments installation, so that follow-up requires suitable tooling or review of an alternative measurement method. Preserve the exact output fixture, 128-row/64 KiB excerpt, and comparison method; do not relax the 20% target.

## Consolidated acceptance follow-up — stale eviction fallback and reconnect reproduction

The stale-eviction fallback now rechecks the captured anchor’s operator-intent revision and exact project/view/source/stream scope after `nextTick`, as well as confirming the previously inspected row was removed and output was evicted. A stale callback returns without changing `scrollTop`, `lostAnchor`, or `followsBottom`. Focused tests cover changed intent, changed scope, a surviving row, no eviction, and the valid removed-row case.

The late-run disconnect was investigated with a short instrumented native reproduction. A temporary optimized bundle logged accepted native interests, health transitions, native poll/push failures, pending-ack failures, and the health/batch state delivered by each bridge drain. It performed repeated Logs activation, Pause, hide, reopen and Overview return with 31 noisy workers and one scheduler. Before the accepted reproduction, the harness was corrected to clear a stale test-only `lab-model-only` WebView localStorage flag; that earlier run had zero rendered rows and was discarded. The clean rerun rendered the expected seven-row excerpt and completed repeated entry without disconnecting. On each reactivation, the native interest was accepted and health progressed Connecting → CatchingUp → Live. The app applied 978 records during the first active segment, 3,410 after reopening and 988 on repeated entry. The maximum outstanding notification remained one. There were no traced poll, push or pending-ack errors.

The longer instrumented run separately observed two `cursor_expired` push errors after a 20-second hidden interval. They carried explicit `missing_from` and `pruned_through` boundaries; the feed then recovered and returned to Live. This is retention-gap recovery, not evidence of a transport disconnect. A different earlier full-run trace ended with a successfully delivered 105-byte state drain containing no log batch, but did not preserve the health transition's underlying error. The implementation publishes Disconnected/Unavailable from the native feed error path, but the old run cannot distinguish transport, RPC, response validation or measurement/state observation as the original trigger. The short lifecycle reproduction did not reproduce the disconnect, so no causal component is established and no product regression was demonstrated. Counts and instrumentation limits are in [the reconnect reproduction record](ui/evidence/m5-live-logs/reconnect-lifecycle-check.json). No deadline, retry, or protocol change was made.

The final follow-up focused frontend suite passed 43/43; frontend lint, typecheck, optimized bundle build and ad-hoc signature verification passed. The full frontend suite had one preceding Issue #6 scheduler-observation failure (182 passed, one failed) and passed 183/183 on immediate rerun. Rust behavior is unchanged by this correction; the previously passing workspace and desktop format, strict Clippy and tests remain applicable. The 20% RSS target is still not met. The alternative resource limits and 60-minute stability campaign have not started because they require explicit owner approval. Manual trackpad momentum, scrollbar dragging, live reading-position interaction, real clipboard paste and VoiceOver remain open.

## Consolidated acceptance verification — source head `cb25e7d`

The focused deferred eviction fallback fix is described above. Its 26 focused Diagnostics/viewport tests pass. `cargo fmt --all -- --check`, strict workspace Clippy, and `cargo test --workspace` pass on this source head (one existing optimized benchmark is ignored). Frontend lint, typecheck and production build pass; the production JavaScript entry remains 667.39 kB minified and Vite reports its existing >500 kB chunk warning.

The full frontend suite was run three times during this follow-up: one run had 182 passed/1 failed, a second had 181 passed/2 failed, and a serial rerun had 182 passed/1 failed. Failures were `src/PortableConfiguration.test.ts` review refresh observations (scheduler, and once profile). The scheduler case also failed when selected by name, while the complete PortableConfiguration file passed 19/19 when run alone. No assertion, timeout or production code was changed. Diagnostics/viewport tests passed 26/26 in isolation. The asynchronous review-observation reliability issue remains open in Issue #6; this follow-up did not establish a fresh base-revision comparison.

An isolated five-minute quiet Logs phase and five-minute Overview phase used the ownership-attributed temporary optimized harness and the `graceful` fixture (startup output only, no continuing record admission during the timed phases). Quiet Logs measured combined GUI-host/WebKit CPU of 0.54% (host 0.12%, WebKit 0.42%), backend CPU 4.18%, peak app-attributable WebKit RSS 122.66 MiB, WebKit physical footprint 174.58 MiB, combined host/WebKit physical footprint 206.44 MiB, daemon RSS 13.31 MiB, and ordinary IPC p95 6.76 ms. The starting transcript showed 20 retained rows, but zero records were applied, no feed batch was delivered, and no journal entries were committed during the measured interval. Overview measured combined GUI/WebKit CPU 0.43% (host 0.11%, WebKit 0.32%), backend CPU 4.21%, peak WebKit RSS 126.92 MiB, WebKit physical footprint 146.58 MiB, combined physical footprint 178.44 MiB, daemon RSS 13.53 MiB, and IPC p95 6.65 ms. No records were admitted in either phase; Overview used one bounded feed drain/notification to settle the scope. Process identities remained stable. The per-phase measurement summary is in [quiet measurement evidence](ui/evidence/m5-live-logs/quiet-followup-summary.json), with sanitized phase captures in [the JSONL file](ui/evidence/m5-live-logs/quiet-followup-measurements.jsonl). These are five-minute quiet-use observations, not a noisy-output or long-term stability result.

The corrected harness completed the full 450-second Snapshot sequence with a current 128-row snapshot at the active endpoint, then completed the matched Live sequence using the same optimized source, fixture behavior and phase schedule. Snapshot active measured 1.06% combined frontend CPU, 137.7 MiB peak WebKit RSS, 157.6 MiB WebKit physical footprint, 189.5 MiB combined host/WebKit physical footprint, 4.70% backend CPU, and 6.40 ms ordinary IPC p95. Live active measured 10.69% combined frontend CPU, 186.0 MiB peak WebKit RSS, 190.3 MiB WebKit physical footprint, 218.0 MiB combined host/WebKit physical footprint, 4.50% backend CPU, and 6.44 ms ordinary IPC p95. Live-minus-Snapshot active physical footprint was 32.63 MiB; combined host/WebKit active footprint difference was 28.53 MiB. Live active CPU increment was 9.63 percentage points. The Live active phase showed seven mounted DOM rows and 128 model-retained rows. Exact phase data is in [the matched summary](ui/evidence/m5-live-logs/matched-450s-followup-summary.json) and [sanitized Snapshot](ui/evidence/m5-live-logs/final-snapshot-450s-measurements.jsonl) and [Live captures](ui/evidence/m5-live-logs/final-live-450s-measurements.jsonl).

Across Live phases, the maximum WebKit RSS was 191.7 MiB, maximum WebKit physical footprint 190.3 MiB, and maximum combined GUI/WebKit physical footprint 218.0 MiB. Active Live RSS was 94.3 MiB above the matched Live Overview baseline; active Snapshot RSS was 45.4 MiB above its Snapshot Overview baseline. The original 20% incremental RSS-reduction target is therefore not met in this matched run. Under the proposed alternative ceilings, all measured absolute memory limits and active CPU limits fit: 250 MiB WebKit physical footprint, 300 MiB WebKit RSS, 150 MiB incremental active RSS, 350 MiB combined footprint, 12% active CPU, 40 MiB additional active physical footprint, and 10 percentage-point incremental CPU. Quiet Logs, Pause, Hidden and inactive Overview CPU also remained below their proposed per-phase limits. **The proposed policy has not received explicit owner approval, so this is a comparison against the proposal, not an accepted replacement gate.** The ten-minute-warm-up plus 60-minute active stability campaign has not run.

Across the 450-second Live sequence the feed applied 91,332 output records in 3,503 drained frames carrying 53,633,946 serialized bytes (the retained journal admitted 121,364 summaries over the daemon run, with 0 ingress omissions and 0 capture interruptions; 117,268 were evicted and 4,096 remained at shutdown). The active five-minute phase applied 73,120 records, reopened applied 8,524, and repeated entry applied 9,688. Snapshot showed 128 retained rows; Live kept 128 in its model and virtualized the mounted DOM to five-to-seven visible rows. The maximum outstanding bridge notification was one. The capture fixture did not omit records; the explicit retention gap after reopen was caused by cursor expiry (`missing_from` 89,117 / `pruned_through` 95,490, followed by a second small expired interval), and remained visible while the feed returned Live in about 8.8 seconds. This did not constitute healthy retained catch-up within five seconds. Ordinary IPC p95 was 6.40–8.72 ms. Journal-admission-to-applied-model and journal-admission-to-visible-paint p95 were not instrumented, and are not claimed as passing. No worker or scheduler identity/generation changed.

A separate ten-second Show All observation mounted all 128 retained rows (about 1,248 DOM nodes); Pause remained independently false. That sample is descriptive only and is not a matched resource benchmark. In the current matched run, Live active RSS rose 94.3 MiB above its Overview baseline versus 45.4 MiB for Snapshot, so the original 20% RSS-reduction target remains unmet. The proposed absolute/relative limits fit the measured campaign, but await explicit owner approval; the 60-minute active stability campaign was not run. This report retains the original failed benchmark and does not claim the finite observations establish a memory ceiling or absence of leaks.

Native trackpad momentum, physical scrollbar dragging, keyboard scrolling during incoming output, actual clipboard copy/paste, and manual VoiceOver remain unverified. The latest correction did not materially change the approved presentation; previously captured normal/minimum light/dark screenshots remain applicable. The measurement harness and builds are disposable files under `/private/tmp`, not production modes or committed artifacts.

## Bounded viewport rendering follow-up — source commit `2e0aa2d`

The reviewed viewport implementation is presentation-only. `useVirtualLogWindow` uses pixel-based positioning, 480 px overscan, estimated wrapped row heights corrected by `ResizeObserver`, top/bottom spacers, stable row keys, and a height cache pruned to the retained excerpt. Width and typography changes invalidate estimates. Leaving the Logs view disconnects the observer and cancels pending presentation work. “Show all retained rows” is reversible and independent of Pause. Native bridge records use a per-batch attribution dictionary to avoid repeating profile/instance identifiers; record text, order, generation, stream, lineage, checkpoint, and acknowledgement behavior are unchanged.

The exact optimized app was rebuilt from source commit `2e0aa2d` with `npm run tauri -- build --bundles app`, then ad-hoc signed and verified with `codesign --verify --deep --strict`. The rendered screenshots and complete phase data are linked in [the native evidence bundle](ui/evidence/m5-live-logs/README.md). The full Snapshot/Live test retained the 128-row/64 KiB excerpt, wrapping and attribution, and checked the same 32 worker/scheduler identities and generations throughout.

### Full matched workload results

CPU is percent of one core. RSS is the harness's per-sample sum of the selected GUI host and newly observed system WebKit WebContent processes. The disposable optimized measurement build contained only local control-socket and diagnostic trace instrumentation beyond the committed product source; the driver was idle in measured phases. The production bundle was separately rebuilt and signature-verified at `2e0aa2d`. The Snapshot process attribution caveat below prevents interpreting this table as a verified app-only memory comparison.

| Mode and phase | Daemon CPU | Daemon + guardians | GUI host CPU | WebKit CPU | Peak daemon RSS | Peak host RSS | Sampled WebKit RSS | IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Snapshot Overview, 30 s | 1.93% | 4.67% | 0.13% | 0.50% | 18.89 MiB | 110.95 MiB | 91.77 MiB | 6.59 ms |
| Snapshot Logs, 300 s | 2.12% | 4.85% | 0.30% | 0.76% | 24.45 MiB | 113.48 MiB | 206.73 MiB | 6.63 ms |
| Snapshot Pause, 20 s | 1.98% | 4.63% | 0.12% | 0.50% | 24.45 MiB | 113.40 MiB | 123.40 MiB | 5.96 ms |
| Snapshot hidden, 20 s | 1.78% | 4.51% | 0.08% | 0.30% | 24.45 MiB | 113.80 MiB | 123.40 MiB | 6.32 ms |
| Snapshot reopened, 20 s | 1.99% | 4.70% | 0.23% | 0.35% | 24.45 MiB | 113.90 MiB | 123.40 MiB | 6.54 ms |
| Snapshot Overview return, 20 s | 2.04% | 4.74% | 0.17% | 0.60% | 24.45 MiB | 113.70 MiB | 123.40 MiB | 7.26 ms |
| Snapshot repeat, 40 s | 2.19% | 4.95% | 0.31% | 0.80% | 24.45 MiB | 114.80 MiB | 123.80 MiB | 6.31 ms |
| Live Overview, 30 s | 1.92% | 4.66% | 0.14% | 0.47% | 24.60 MiB | 109.70 MiB | 91.27 MiB | 9.36 ms |
| Live Logs, 300 s | 1.80% | 4.43% | 4.53% | 5.97% | 24.70 MiB | 109.88 MiB | 176.77 MiB | 7.03 ms |
| Live Pause, 20 s | 2.01% | 4.80% | 0.19% | 0.55% | 24.70 MiB | 109.98 MiB | 178.36 MiB | 6.49 ms |
| Live hidden, 20 s | 1.85% | 4.57% | 0.08% | 0.20% | 24.70 MiB | 110.25 MiB | 179.48 MiB | 6.28 ms |
| Live reopened, 20 s | 2.42% | 4.94% | 4.26% | 5.04% | 24.70 MiB | 110.39 MiB | 179.53 MiB | 7.40 ms |
| Live Overview return, 20 s | 1.97% | 4.75% | 0.16% | 0.55% | 24.75 MiB | 110.33 MiB | 179.78 MiB | 7.01 ms |
| Live repeat, 40 s | 1.78% | 4.41% | 4.54% | 5.88% | 24.75 MiB | 110.41 MiB | 180.16 MiB | 6.68 ms |

The active Live frontend used 10.50% combined host+WebKit CPU, compared with 1.06% for Snapshot in this run. This is lower than the earlier 13.70% Live reading, with no separate CPU threshold claimed. Daemon plus guardians stayed below 5% in these measured phases. Live active IPC p95 was 7.03 ms.

### Memory target and process accounting

Within-mode subtractions from Overview produce a Snapshot active RSS increment of **114.97 MiB** (206.73 − 91.77) and a Live increment of **85.50 MiB** (176.77 − 91.27). If the selected process sets were equivalent and fully attributable to Roost, that would be a 25.6% reduction and would exceed the approved 20% target. They were not demonstrated equivalent: the harness observed four new WebKit PIDs during Snapshot active Logs and one during Live. A focused repeat confirmed that WebKit content processes are launched under PID 1 (`launchd`), so ordinary parent-tree inspection cannot attribute them to the Roost WebView; `launchctl procinfo` requires privileges unavailable to this test. The harness sampled newly appearing system WebKit processes and did not save an ownership discriminator. **Therefore the 20% app-only RSS target is not yet claimed as passed.** The exact run data is retained in `ui/evidence/m5-live-logs/light-full-measurements.jsonl`; do not discard the anomalous PID interval or treat it as proof of improvement.

The Live Overview renderer's `vmmap` physical footprint was 61.6 MiB current / 152.6 MiB peak; the selected renderer during active Logs was 135.9 MiB current / 197.2 MiB peak. Active-minus-Overview was +74.3 MiB current and +44.6 MiB peak for that selected process. Its WebKit Malloc region grew from 56.7 MiB resident / 39.6 MiB dirty / 40.3 MiB allocated to 138.5 MiB / 45.3 MiB / 79.1 MiB; owned unmapped graphics changed from 120.9 MiB virtual / 11.1 MiB dirty to 158.2 MiB / 76.4 MiB. The heap summary rose from 38.9 MiB to 66.8 MiB, mostly untyped non-object allocations. `xcrun xctrace` was unavailable, and these VM-region/heap summaries do not identify the allocation owner. No physical-footprint gate is inferred. The five-minute Live RSS rose gradually to 176.8 MiB; the 40-second repeated phase reached 180.2 MiB. Neither interval establishes a ceiling or absence of a leak.

### Records, viewport, and complete-transcript trade-off

The Live daemon committed 112,254 journal entries across the measured phases. The fixture reported zero capture omissions/interruption markers. The client applied 90,656 output records across active/reopened/repeat phases; 53,336,698 feed bytes were drained, with 3,604 bridge notifications and 3,605 drains across the run. The single-outstanding-notification maximum remained one. The model retained up to 128 rows; the active DOM mounted five transcript rows plus spacers (511 total DOM nodes), with 128 exposed as the transcript set size. There were no omission-producing markers in this particular workload; the separate previously accepted omission fixture remains the evidence for gap presentation.

“Show all retained rows” displayed 128 rows and 1,248 total DOM nodes. In a separate 10-second native observation after switching from compact mode, sampled WebKit RSS was 156.83 MiB versus the preceding 60-second compact active phase's 138.03 MiB peak. This is a single short observation, not a matched mode benchmark or an app-wide physical-footprint comparison. Show All is an explicit, higher-resource selection/copy mode; the default acceptance workload remains virtualized. Pause remained independent. A DOM selection range across first/last rows was verified previously; clipboard paste itself was not.

### Final checks and remaining acceptance

- `cargo test --workspace`: **183 passed, 1 existing optimized benchmark ignored**.
- Workspace `cargo clippy --workspace --all-targets -- -D warnings`: passed.
- Desktop `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`: **23 passed, 6 external-daemon/worker tests ignored**; nested strict Clippy and formatting passed.
- Focused frontend virtualization/Logs/Diagnostics tests: **36 passed**.
- Frontend lint, typecheck and production build passed. The existing Vite warning remains for the 667.39 kB main chunk; no warning threshold was raised.
- Full frontend suite: **175 passed, 1 failed** in the latest run. The failure was `requires a fresh review after a scheduler observation is changed`; a prior full candidate run failed `keeps a review blocked when profile observations disappear until a fresh review is made` instead. These are the known intermittent Issue #6 PortableConfiguration observation tests; no assertion or timeout was changed.
- Optimized native app build and ad-hoc signature verification passed on source commit `2e0aa2d`.

Native light/dark active, Show All and minimum-size screenshots are available in the evidence bundle. Pause, paused manual Refresh, Resume, hide/reopen and identity continuity were exercised in the harness. Page Up/Page Down were checked in the earlier native interaction run. Trackpad momentum, scrollbar dragging, concurrent operator scroll with incoming output, actual clipboard paste, and manual VoiceOver remain unverified. These are not marked as passed. The 20% RSS target remains open because the current process accounting cannot establish app-only Snapshot ownership; the PR stays draft for focused review of this final evidence and that remaining acceptance blocker.

## Post-merge 60-minute resource campaign — merged tree `c0b497bb639cd08948096ef917810c62bf7cf6da`

The owner-approved resource policy was evaluated with the ownership-attributed optimized native harness after PR #37 merged. The app and fixture ran for a 60-minute noisy phase. The daemon continued supervising the fixture; all 32 worker identities and generations remained unchanged. The measured source tree included the stale deferred-eviction correction. Raw disposable output is under `/private/tmp/roost-pr37-stability-20261214` and is not committed.

**This is not a passing 60-minute active-Logs stability result.** During the visible-window run, the desktop changed to a stale Dashboard snapshot and disabled its log interest twice. The app displayed “Checking daemon connection” and “Live output is unavailable” while the window remained visible. From the native interest trace, the two inactive periods lasted about 13m33s and 9m36s (about 23m09s total); Logs was active for only about 37 minutes of the measured hour. These intervals are retained, not excluded. The campaign therefore cannot establish active-Logs CPU or sustained-memory acceptance, even though the sampled numerical memory values stayed below the proposed absolute ceilings.

At the first transition, the last log drain was healthy and the native trace recorded no preceding push, poll, acknowledgement, window-hide or window-visible failure. A fresh `daemon.status` request and an explicit `dashboard_snapshot` invocation succeeded during the stale interval. The application had withdrawn its subscription because Dashboard freshness is the source of the Diagnostics connection state. The trace does not identify why the store stopped producing fresh observations. At the measured revision, `dashboard.ts` had no frontend deadline for an unsettled invoke, making that a plausible failure mode but not a proven cause. On each later activation, the native feed was accepted and progressed through catch-up to Live. `cursor_expired` errors after the inactive intervals carried explicit missing/pruned boundaries and are expected retention recovery, not evidence of the initiating disconnect.

The 60-minute process-attributed observations were:

| Measurement | Result | Policy comparison |
| --- | ---: | --- |
| Peak WebKit RSS | 198.64 MiB | Below 300 MiB |
| Peak WebKit physical footprint | 201.67 MiB | Below 250 MiB |
| Peak combined GUI/WebKit physical footprint | 229.60 MiB | Below 350 MiB |
| Peak daemon RSS | 17.25 MiB | Below existing 50 MB budget |
| Ordinary IPC p95 | 6.92 ms | Below existing 100 ms budget |
| Five-to-ten-minute median WebKit RSS | 191.73 MiB | Reference window |
| Fifty-five-to-sixty-minute median WebKit RSS | 198.53 MiB | +6.80 MiB; below the 30 MiB growth limit |
| Five-to-ten-minute median WebKit physical footprint | 132.08 MiB | Reference window |
| Fifty-five-to-sixty-minute median WebKit physical footprint | 108.47 MiB | −23.61 MiB; no positive growth |
| Final 30-minute RSS trend | +0.030 MiB/min | Below +0.5 MiB/min |
| Final 30-minute WebKit physical-footprint trend | −0.320 MiB/min | No positive trend; below +0.25 MiB/min |

These are measured observations, not a stability pass: the app was disconnected from live Logs for about 38% of the phase. Full-phase average CPU was 2.69% GUI host, 3.64% WebKit, 6.33% combined frontend, 1.66% daemon and 4.23% daemon plus guardians. Because the Logs interest was inactive for substantial intervals, the 6.33% frontend average is not comparable to the active noisy Logs limit. Across the phase the app applied 544,198 records / 320,977,012 serialized bytes, with 21,865 drains/notifications and at most one outstanding notification. The daemon committed 909,206 journal entries during the measured interval; at shutdown, 915,172 total summaries had been admitted, 4,096 were retained and 911,076 had been evicted. There were no capture omissions or pipe/exit interruptions. The foreground GUI remained alive and the single app-attributed WebKit renderer was sampled throughout. No Snapshot-mode 60-minute pairing was run, so the active physical-footprint delta and incremental RSS criteria are not established by this campaign.

The five-minute quiet Logs and five-minute inactive Overview observations recorded earlier remain: 0.54% and 0.43% combined GUI/WebKit CPU, respectively. Quiet Logs had no newly admitted fixture records. The separate ten-second Show All observation mounted 128 rows / about 1,248 DOM nodes and sampled 156.83 MiB WebKit RSS versus 138.03 MiB in the preceding compact interval; this was not a matched measurement. The 450-second matched Snapshot/Live campaign remains the valid paired resource comparison: Live active CPU was 10.69% versus Snapshot 1.06%; Live active WebKit physical footprint was 190.3 MiB versus 157.6 MiB (+32.63 MiB); Live active RSS was 94.3 MiB above its Overview baseline. It fit the proposed CPU, physical-footprint-delta and incremental-RSS ceilings for that shorter fixture, but does not substitute for the failed sustained active-Logs run.

### Owner-run native interaction checklist

Use a populated live transcript with the 32-process fixture, in both light and dark appearances where visual state matters:

1. Scroll upward with trackpad momentum while output arrives; verify the reading row remains anchored and the interface does not snap to the bottom.
2. Drag the physical scrollbar, then use Arrow, Page Up and Page Down keys while output arrives; verify reading position and keyboard focus remain predictable.
3. Switch Compact ↔ Show All while paused, then while receiving output; verify the logical row/offset is preserved and Pause does not change.
4. Pause, use Refresh while paused, and Resume; verify the displayed snapshot and subsequent live progression.
5. Scroll to the bottom; verify bottom-follow resumes and any lost-anchor notice clears.
6. Select text spanning multiple rows, press Cmd+C, and paste into TextEdit; verify text and line boundaries.
7. Tab/Shift+Tab through controls and inspect focus restoration after view changes. Use VoiceOver to navigate the transcript, row attribution, status and controls.

The automated checks cover deterministic anchor revisions, scope displacement, compact/Show All transitions, Pause/Refresh/Resume state, hidden release and transcript batch application. Physical trackpad momentum, physical scrollbar dragging, real clipboard paste, hands-on keyboard/focus behavior and manual VoiceOver remain **unverified** and require owner interaction. Do not mark them complete based on DOM semantics or screenshots.

Healthy native evidence is available at [light, normal](ui/evidence/m5-live-logs/review-followup-light.png), [dark, normal](ui/evidence/m5-live-logs/review-followup-dark.png), [light, minimum size](ui/evidence/m5-live-logs/review-followup-light-minimum.png), and [dark, minimum size](ui/evidence/m5-live-logs/review-followup-dark-minimum.png). These screenshots show the healthy connected/live state; the disconnected states above are separately captured in the disposable run logs.

**Disposition at the initial PR #38 report:** PR #37 was merged, but the live Logs sustained acceptance gate remained open because the hour was not continuously active. The Dashboard watchdog addressed the plausible unsettled-invoke failure mode without asserting it caused the observed run. The initial native lifecycle reproduction did not identify why Dashboard freshness stopped. The later focused native lifecycle verification and repeated 60-minute campaign are recorded below. Preserve the original failed 20% incremental-RSS results and all Issue #6/#7 and Milestone 6 gates. A finite run does not prove absence of a long-term memory leak.

## Dashboard snapshot recovery follow-up — initial implementation at `e902bcd`

The desktop store now gives each `dashboard_snapshot` invoke a five-second frontend deadline, above the daemon's existing three-second command deadline. Since Tauri's public `invoke` API cannot cancel an already-issued command, timed-out and displaced invocations remain tracked with a hard cap of two unsettled requests. A retry can recover a stalled UI bridge, but no third request is launched while both slots remain occupied. When a pending call eventually settles, the store schedules a bounded fresh read. Scope revisions prevent late responses from replacing newer project/page state. Hide/reopen displaces an old in-flight request and begins a fresh read within the same cap. A reused window does not reset an occupied native invoke slot; if both slots remain stuck, quitting and relaunching the GUI resets the desktop bridge while daemon-owned services continue.

At the initial implementation head, focused tests covered an unresolved read, retry success, a late stale reply, the two-request admission ceiling, recovery after capacity becomes available, and hide/reopen with a fresh scoped read. The dashboard test file passed 13/13; the full frontend suite passed 186/186; frontend typecheck and lint passed. The optimized native app bundle built and passed ad-hoc signature verification. The production JavaScript entry was 668.10 kB minified and retained Vite's existing chunk-size warning. Final follow-up results at `8184e75` are recorded below.

At the initial implementation head, the long-run disconnect had not been causally reproduced or verified resolved by this guard. No extended campaign was run. The subsequent focused native lifecycle results and remaining causal uncertainty are recorded below; the live Logs sustained acceptance gate remains open.

### PR #38 focused native recovery verification — source commit `8184e75d5715bed47cf3d2e5a15cd70fb3821753`

The timeout presentation was changed to **Dashboard refresh timed out** and now says Roost will retry when possible, recommends quitting and relaunching only if the problem persists, and explicitly says supervised workers and schedulers continue running. This matches the verified Tauri lifecycle: hiding, minimizing or reopening a reused window does not free a permanently unsettled `invoke`; quitting and relaunching the desktop creates a fresh store/bridge. It does not stop the separately owned daemon.

A short native lifecycle run used the optimized app built from `8184e75` plus temporary instrumentation in a disposable worktree under `/private/tmp`. The instrumentation recorded only request IDs, scope revisions, outcomes, visibility, freshness and Logs-interest/feed-health transitions; it did not record project paths, names, output text or cursor values. A 31-worker fixture and scheduler ran throughout. The instrumented app was ad-hoc signed and signature-verified. Temporary harness/build files and raw traces are not production modes or committed artifacts.

- **Controlled transient stall:** A one-shot seven-second delay was injected into a Dashboard snapshot. The frontend deadline fired at five seconds. Its two-second retry reached the daemon while the original read was still in flight and received `busy`; the next bounded retry ran after the original settled and succeeded. Dashboard freshness changed back to current, and Logs recovered from `Fallback` through `CatchingUp` to `Live`. The delayed original response was recorded as timed out and did not replace current state. The sanitized sequence and timestamps are in [the timeout-recovery trace](ui/evidence/m5-dashboard-recovery/dashboard-events-timeout-recovery.json).
- **Minimize/reopen with an outstanding request:** A second delayed request was dispatched, the native window was minimized and reopened, and a fresh request in the new scope completed while the old request remained outstanding. The old response later settled without displacing the fresh Dashboard snapshot. Native traces show the old Logs interest released while hidden, a new interest accepted after visibility returned, and feed health progressing `CatchingUp` to `Live`. The retained cursor had an explicit journal-expiration gap, which remained disclosed in the transcript; the run does not claim gap-free continuity. The worker/scheduler identity comparison passed. Evidence: [the hide/reopen trace](ui/evidence/m5-dashboard-recovery/dashboard-events-hide-reopen.json).
- **Persistent exhaustion and relaunch:** Two controlled held requests occupied both slots. The trace shows exactly two dispatches followed by `refresh_skipped` with `outstanding_limit`; no third native invocation was sent. The UI presented the revised actionable timeout message. The harness then quit and relaunched only the GUI, removed the injected hold, verified a fresh connected Dashboard, reopened Logs, and confirmed worker/scheduler identities and generations were unchanged. Logs again reached `Live`. Evidence: [the exhaustion trace](ui/evidence/m5-dashboard-recovery/dashboard-events-exhausted.json); the exact timeout message is recorded in [the evidence README](ui/evidence/m5-dashboard-recovery/README.md).

These results verify the bounded recovery behavior and the recommended persistent-failure recovery action. They do **not** establish the cause of the earlier 60-minute Dashboard freshness interruption. That causal uncertainty remains open. Two preliminary disposable-harness attempts were aborted: one CLI fixture connection went idle and closed before later fixture reads, and another had an output-selector/handle mismatch. The harness was corrected to refresh and safely close fixture clients and use the current view selector; the successful run above completed all lifecycle assertions. These were harness setup failures, not product failures, and their data was not used as acceptance evidence.

On the PR branch at `8184e75`, the focused Dashboard suite passed **14/14**, the full frontend suite passed **187/187**, `npm run typecheck` and `npm run lint` passed, and `npm run tauri -- build --bundles app` completed. The production bundle is 668.15 kB minified; Vite's existing >500 kB chunk warning remains. The resulting macOS app was ad-hoc signed and passed `codesign --verify --deep --strict`. The timeout-message change follows the existing Dashboard notice hierarchy; no layout or theme change was made. No new screenshots were needed for this copy-only refinement.

At that point, no full sustained Logs campaign had been repeated. The preceding 60-minute run remained invalid for active-Logs stability acceptance because the subscription was inactive for approximately 23m09s. The later successful campaign and remaining causal uncertainty are recorded in the next section. Manual interaction/VoiceOver checks and all Issue #6/#7 investigations remain open. Do not infer from finite measurements that there is a long-term memory ceiling.

### Repeated 60-minute active Logs campaign after PR #38 recovery verification — 2026-12-14

After the short native recovery test passed, the 60-minute noisy Logs campaign was rerun using production code revision `8184e75d5715bed47cf3d2e5a15cd70fb3821753`. The optimized app was built from that code in a disposable worktree with temporary native control and diagnostic tracing, then ad-hoc signed and signature-verified. Private process responsibility attribution was used only in the disposable benchmark harness. The 31-worker plus scheduler fixture ran for the entire **3,600.02-second** measured phase; the first ten minutes served as warm-up and were retained in the samples. No queue-probe projects were enabled. The full summary is in [the machine-readable stability evidence](ui/evidence/m5-dashboard-recovery/stability-2026-12-14.json). The unmodified per-sample capture is under `/private/tmp/roost-pr38-stability-20261214b`.

The native trace recorded **724/724 successful Dashboard snapshot settlements**, one continuously active Logs interest for the measured phase, no hidden-window event, no feed transition away from Live after initial catch-up, and no push/poll failures. All 32 worker/scheduler identities and generations remained unchanged under repeated identity checks. The daemon admitted 905,838 summaries over its lifetime (899,844 committed during the measured active phase), with zero capture omissions or pipe/exit interruptions; 871,672 output records were applied, 35,939 bridge notifications were delivered, and the maximum outstanding notification count was one. The recent-output excerpt notice reflects its bounded display window; no capture or retention gap was reported during this run.

| Active Logs measurement | Result | Limit | Assessment |
| --- | ---: | ---: | --- |
| Combined GUI host + WebKit CPU | 10.43% of one core | 12% | Pass |
| Peak WebKit physical footprint | 190.00 MiB | 250 MiB | Pass |
| Peak WebKit RSS | 200.28 MiB | 300 MiB | Pass |
| Peak combined GUI/WebKit physical footprint | 217.33 MiB | 350 MiB | Pass |
| Peak daemon RSS | 17.73 MiB | Existing 50 MB budget | Pass |
| Ordinary local IPC p95 | 7.304 ms | 100 ms | Pass |
| Maximum outstanding notifications | 1 | 1 | Pass |

The five-to-ten-minute versus fifty-five-to-sixty-minute WebKit RSS median increased from **187.63 to 200.08 MiB** (**+12.45 MiB**, within the 30 MiB limit). WebKit physical-footprint median changed from **136.05 to 133.98 MiB** (**−2.07 MiB**, within the 20 MiB limit). The final 30-minute linear trends were **+0.130 MiB/min RSS** and **+0.099 MiB/min physical footprint**, below the respective +0.5 and +0.25 MiB/min limits. The separate ten-second Show All observation displayed all 128 retained rows (1,249 DOM nodes); peak WebKit RSS was 202.81 MiB and combined GUI/WebKit physical footprint was 173.20 MiB. Show All is a separate mode, not part of the compact active-phase medians.

The separately accepted 450-second matched Snapshot/Live comparison remains the source for relative limits: Live-minus-Snapshot active physical footprint was +32.63 MiB (40 MiB limit), active frontend CPU delta was +9.63 percentage points (10 point limit), and Live active RSS above its Overview baseline was +94.30 MiB (150 MiB limit). The current 60-minute run passed the absolute and stability limits; quiet Logs and inactive Overview CPU measurements remain the prior five-minute observations recorded above. Journal-admission-to-applied-model and journal-admission-to-visible-progression percentiles remain uninstrumented and are not claimed as passing here.

The prior failed 60-minute campaign remains preserved above: it lost the Logs interest for approximately 23m09s and is not retroactively counted as a pass. One initial retry attempt on this date also exited before timed measurement because the harness was pointed at the non-instrumented production executable and its disposable control socket never appeared; it produced no acceptance samples. The successful rerun used the instrumented disposable app built from the same production code revision. The earlier long-run Dashboard freshness interruption was **not reproduced**, but its cause is still unknown; this run does not prove the watchdog caused or fixed that historical event. A finite 60-minute test does not establish the absence of a long-term memory leak. Manual trackpad/scrollbar, actual clipboard paste, keyboard/focus and VoiceOver acceptance remain open.

### Post-merge short delivery acceptance — 2026-12-15

The separate short native delivery check and its exact scope accounting are recorded in [Milestone 5 live Logs delivery verification](milestone-5-live-logs-delivery-verification.md). Journal-to-model p95 was 95.737 ms; sampled journal-to-visible progression p95 was 482.353 ms; after a 2.007-second hidden interval, retained catch-up and healthy Live state returned in 0.792 seconds. All scoped worker records reconciled with applied sequences. This did not repeat resource acceptance or establish the cause of the historical Dashboard interruption.
