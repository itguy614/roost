# Milestone 5.3 live Logs — native evidence

## Current PR #37 acceptance follow-up — source head `cb25e7d`

The corrected owner-attributed Snapshot and Live runs completed the same 450-second phase sequence. Results and all proposed thresholds are in [`matched-450s-followup-summary.json`](matched-450s-followup-summary.json); sanitized per-phase data are in [`final-snapshot-450s-measurements.jsonl`](final-snapshot-450s-measurements.jsonl) and [`final-live-450s-measurements.jsonl`](final-live-450s-measurements.jsonl). Five-minute quiet Logs and inactive Overview measurements are in [`quiet-followup-summary.json`](quiet-followup-summary.json) and [`quiet-followup-measurements.jsonl`](quiet-followup-measurements.jsonl). The stale-anchor and repeated reconnect findings are in the [verification report](../../../milestone-5-desktop-live-logs-verification.md) and [`reconnect-lifecycle-check.json`](reconnect-lifecycle-check.json).

The original 20% incremental WebKit RSS reduction requirement remains a historical failed gate. The new matched run did **not** satisfy that legacy target. It fits the proposed replacement absolute and incremental memory/CPU limits, but the proposal has not received explicit owner approval; the 60-minute stability campaign was not run. See the summary for measured values and unmeasured delivery percentiles. The disposable app used a private macOS responsibility API, validated against the Roost host; it is measurement tooling only and is not part of Roost.

The matched sequence reported 121,364 journal admissions over daemon lifetime, zero capture omissions or unknown interruptions, 91,332 live records applied, and a maximum of one outstanding bridge notification. Process identities/generations remained stable. The 20-second hidden interval exceeded the fixture's retained journal window and recovered with an explicit gap notice; this is not a healthy retained-catch-up measurement. Quiet observations met the proposed phase CPU ceilings. These finite runs do not establish a long-term memory ceiling or prove absence of leaks.

## Historical ownership-attributed run (superseded)

The ownership-attributed matched run is the current resource evidence; older figures later in this file are historical and superseded. It measured source commit `0279cf2893ff3e3edea60250a2cb27d30956aaec`. Full one-second phase and renderer samples are in [`ownership-aware-full-measurements.jsonl`](ownership-aware-full-measurements.jsonl), with phase summaries and attribution metadata in [`ownership-aware-acceptance.json`](ownership-aware-acceptance.json). The corresponding method, results and interaction limitations are documented in [the verification report](../../../milestone-5-desktop-live-logs-verification.md).

The run used a private macOS responsibility API to attribute WebKit renderers to the Roost app, validated on Apple Silicon macOS 26.6.2 only. The API is unsupported and used in the temporary measurement harness, not production. The approved 20% RSS reduction target **failed**: Live incremental active RSS was 91.78 MiB versus 45.42 MiB for Snapshot (the Live maximum to meet the target is 36.34 MiB). The earlier apparent 25.6% improvement must not be cited as passing evidence. Physical-footprint and ownership limitations are in the report. A separate MallocStackLogging attempt was inconclusive and is excluded from benchmark measurements.

Updated light captures from the ownership-attributed run: [active](ownership-live-active.png), [Show All](ownership-live-show-all.png), [paused](ownership-live-paused.png), [reopened](ownership-live-reopened.png), and [minimum-size window](ownership-live-minimum.png). The minimum-size capture was taken in the final harness phase after its feed reported Disconnected, so it documents stale/offline presentation and is not evidence of a healthy live stream. Existing [dark active](dark-active.png) and [dark minimum](dark-minimum.png) captures remain representative; this follow-up changed anchoring and validation, not the visual layout.

These captures are from the optimized native macOS app on Apple Silicon, macOS 26.6.2, using the existing 32-process synthetic output fixture (31 queue workers and one scheduler). The disposable measurement build includes a local-only control socket and diagnostic trace instrumentation; the driver was idle during measured phases. The production bundle was separately rebuilt and signature-verified at source commit `2e0aa2d`. Light captures came from the matched resource run; dark captures came from a short interaction/screenshot run. The minimum window was set to 720 × 460 logical points.

The output fixture emitted about 240 stdout/stderr summaries per second, each with approximately 400 bytes of text. It is a rendering stress fixture, not representative Laravel output. The previously accepted Laravel 13.43/Herd PHP 8.5.13 output verification remains the source for representative Laravel quality.

## Captures

- Light: [active Logs](light-active.png), [Show all retained rows](light-show-all.png), [paused](light-paused.png), [reopened](light-reopened.png), and [minimum window](light-minimum.png).
- Dark: [active Logs](dark-active.png), [Show all retained rows](dark-show-all.png), and [minimum window](dark-minimum.png).

The images show native rendered windows. The minimum-size screenshots retain the Diagnostics controls, continuity notice, and scrollable transcript. “Show all retained rows” mounted 128 transcript records; compact mode mounted five transcript rows in the full workload. The transcript model retained its 128-row/64 KiB bound. Toggling presentation did not change Pause state.

## Matched optimized workload

The full run used one app and daemon per mode, with the same 32-process fixture and identity checks throughout. Phases were 30 s Overview, 300 s active Logs, 20 s Pause, 20 s hidden, 20 s reopened Logs, 20 s Overview, and 40 s repeated Logs. The raw phase samples are in [light-full-measurements.jsonl](light-full-measurements.jsonl); the short dark capture run is in [dark-quick-measurements.jsonl](dark-quick-measurements.jsonl).

Live active phase results:

- Tauri host CPU 4.53%; WebKit CPU 5.97%; combined backend CPU 4.43% (daemon plus guardians).
- Peak daemon RSS 24.70 MiB; peak Tauri host RSS 109.88 MiB; sampled WebKit RSS peak 176.77 MiB.
- Ordinary IPC p95 7.03 ms.
- 3,000 bridge notifications and drains; 42,765,404 serialized bytes; 72,440 output records applied; maximum outstanding native notification 1.
- Five transcript DOM rows mounted (the remaining list children are spacers); 511 total DOM nodes. The accessibility set size remained 128. All 32 supervised process identities and generations remained unchanged.

The paired Snapshot run reported host CPU 0.30%, WebKit CPU 0.76%, and active peak WebKit RSS 206.73 MiB; its Overview peak was 91.77 MiB. Four WebKit content PIDs appeared during Snapshot Logs, compared with one during Live Logs. The sampler includes newly observed system WebKit content processes, and did not record parent-process attribution, so this run cannot establish that all four Snapshot PIDs belonged to Roost. The naive aggregate delta is +114.97 MiB Snapshot versus +85.50 MiB Live (25.6% lower for Live), but that comparison is not accepted as proof that the 20% memory target passed until process ownership is verified. Per-process physical-footprint snapshots also selected only the largest renderer, so they are not a paired app-wide physical-footprint comparison.

The focused parent-process probe and Show All observation are preserved in [webkit-process-attribution.json](webkit-process-attribution.json) and [show-all-resource.json](show-all-resource.json).

Across the full Live run, 90,656 output records were applied, 53,336,698 serialized feed bytes were drained, 3,604 notifications were delivered, and the maximum outstanding notification count remained one. The 20 s hidden phase generated one visibility-transition notification/drain and no further polling activity. Reopened Logs resumed from the applied checkpoint and retained the continuity notice.

## Memory interpretation and acceptance status

The screenshot and DOM measurements confirm that viewport rendering bounded mounted transcript rows. The approved memory acceptance target is **not claimed as passed**.

Live Overview WebKit physical footprint was 61.6 MiB current / 152.6 MiB peak. During active Logs, the selected WebKit process reported 135.9 MiB current / 197.2 MiB peak. Its WebKit Malloc region changed from 56.7 MiB resident / 39.6 MiB dirty / 40.3 MiB allocated at Overview to 138.5 MiB resident / 45.3 MiB dirty / 79.1 MiB allocated during active Logs. Owned unmapped graphics changed from 120.9 MiB virtual / 11.1 MiB dirty to 158.2 MiB / 76.4 MiB. The heap summary reported 38.9 MiB of allocations at Overview and 66.8 MiB active, mostly untyped non-object allocations. These measurements show allocator and graphics growth; they do not identify a definitive source or establish a long-term memory ceiling. Physical-footprint values are for the selected renderer only, not a sum of all WebKit processes.

The Snapshot active phase briefly observed four newly appearing WebKit content PIDs, while Live used one. Because the harness selected all newly appearing system WebKit content processes without recording their parent-process ownership, the raw summed Snapshot RSS is not sufficient to establish a matched Roost-only comparison. The target remains unverified; further focused process attribution is needed before final engineering approval.

The five-minute Live RSS timeline rose through about 174 MiB by 210 seconds and reached 176.8 MiB at the end. The 40-second repeated entry peaked at 180.2 MiB. This short repeat phase is not evidence of a memory ceiling or absence of a leak.

## Interaction and accessibility status

Verified in the native run: Pause, manual Refresh while paused, Resume, hidden/reopen, compact/Show all toggle, continuity presentation, and retained process identity. Automated component tests cover variable row heights, overscan, resize invalidation, measurement-cache pruning, observer release, eviction, and complete transcript rendering. Show All exposed 128 rows and 1,248 total DOM nodes; its separate short sample recorded 156.83 MiB WebKit RSS versus the preceding compact active phase peak of 138.03 MiB. This is not a matched CPU or physical-footprint benchmark. Treat Show All as the higher-resource selection/copy mode. A DOM selection range spanning the first and last rows was verified in the preceding native check.

Trackpad momentum, physical scrollbar dragging, native keyboard scrolling, actual clipboard paste, and manual VoiceOver were not verified in this run. Manual VoiceOver remains open.

The full frontend suite reproduced one known intermittent PortableConfiguration observation test failure (`keeps a review blocked when profile observations disappear until a fresh review is made`). The suite had 175 passing and one failing test on this run. The previously observed scheduler-observation race passed. Preserve Issue #6 tracking; no assertions or timeouts were weakened.
