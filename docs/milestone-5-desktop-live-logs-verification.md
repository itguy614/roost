# Desktop live Logs verification

The Logs pane follows a selected worker or scheduler transcript within the existing Diagnostics layout. The existing project, source and stream controls, Pause, Resume and Refresh remain available. Freshness and gaps use the existing status and warning regions. Output stays plain text. A snapshot-only daemon still uses the existing Diagnostics read coordinator and the existing bounded snapshot display.

The native window coordinator shares its notification ticket with the other Diagnostics interests. The log interest identifies the project, source and current view owner. It closes on Pause, hide, minimize, close and scope displacement. One explicitly requested read while paused leaves the view paused. A batch can combine up to four validated daemon frames, at most 128 records and 128 KiB of wire data. The native coordinator stages one batch and waits for the WebView application acknowledgement. A stuck acknowledgement releases the transport while keeping that pending batch eligible for recovery. The coordinator advances the numeric checkpoint, cursor and lineage only on application acknowledgement. Repeated acknowledgement is idempotent within the active generation.

The bounded WebView model keeps 128 rows and 64 KiB of UTF-8 output. It uses stable lineage and sequence keys, batches visible updates, and keeps the reading anchor while that row is retained. When the inspected row expires from the display, the pane reports it and shows the oldest available row. Current subscribers see explicit notices for discarded recent-start history, uncertain journal eviction, capture interruptions and daemon lineage replacement. Capture gaps retain their original stream, process, slot and generation. Each gap marker is displayed individually.

The native profiling fixture uses disposable state on arm64 macOS. The two modes use the same foreground project and an optimized native bundle, one GUI process per mode, 31 noisy workers and one scheduler. Each fixture process emits one 400-byte diagnostic line to each pipe every 250 ms. Queue probes are disabled in both modes. A test-only control socket in the measurement bundle drives navigation and captures end-of-phase state. The driver remains idle during measurement, and the production source contains no control socket. Each mode measures 30 seconds of Overview, five minutes of active Logs, 20 seconds each for Pause, minimized window, reopening and return to Overview, and 40 seconds for repeated Logs entry. Each periodic IPC sample verifies all worker and scheduler instance identities and generations.

The memory comparison uses peak WebKit RSS during active Logs minus the same mode’s Overview peak. Delivery totals count acknowledged records. A view’s displayed total counts rows retained in the rendered excerpt at observation time. This keeps journal admissions, capture omissions, applied records and bounded display eviction independently visible.

## Verification results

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

### Acceptance still open

The corrected optimized bundle has not completed the required full matched sequence (Overview, five-minute active Logs, Pause, hidden, reopen, return to Overview and repeated entry). The temporary runner intermittently remained on “Checking daemon connection” before the first project view; a paired attempt also failed to populate the legacy snapshot rows. The runner stopped before the long phases, so neither is counted as a successful measurement. A short successful live smoke observed about 30 MiB incremental WebKit RSS and 6.41% WebKit CPU over four seconds, with 936 applied records and 128 displayed; this does not close the 20% target. Repeat the full matched run with a stable native launch/connection harness before requesting merge approval.

Representative Laravel worker output also remains unverified. The disposable Laravel 13.43 fixture's `artisan queue:work` exits 255 with no stdout or stderr when invoked directly outside Roost, and the supervised attempt produced no worker output; this shows the fixture is invalid, not a Roost regression. Its scheduler process started, but the smoke did not capture a scheduled tick. Do not treat the synthetic Rust output or this failed fixture as Laravel acceptance. Repeat with a known-working, isolated Laravel fixture and capture worker plus scheduler output, retained history duration and omission presentation before final approval.

Native follow-up screenshots from the short run (light and dark, normal and minimum window sizes):

| Appearance | Normal | Minimum window |
| --- | --- | --- |
| Light | ![Live Logs follow-up, light](ui/evidence/m5-live-logs/review-followup-light.png) | ![Live Logs follow-up, light minimum](ui/evidence/m5-live-logs/review-followup-light-minimum.png) |
| Dark | ![Live Logs follow-up, dark](ui/evidence/m5-live-logs/review-followup-dark.png) | ![Live Logs follow-up, dark minimum](ui/evidence/m5-live-logs/review-followup-dark-minimum.png) |
