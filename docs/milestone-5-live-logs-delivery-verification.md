# Milestone 5 live Logs delivery verification

**Status:** The focused native delivery requirements were measured successfully. Manual owner interaction and VoiceOver checks remain open.

## Tested build and method

- Merged tree: `5c7d5ac2326db533ba5f3210324c66ed3312c3a` (PR #38 merge).
- Production source revision exercised: `8184e75d5715bed47cf3d2e5a15cd70fb3821753`.
- Host: Apple Silicon macOS, 2026-12-15.
- Native app: optimized Tauri app bundle built in a disposable worktree. Temporary diagnostics recorded journal sequence admission times and native model-ack sequence/checkpoint times; the worktree also carried the existing disposable window-control socket. No tracing or control code was added to the product tree.
- Fixture: 31 supervised worker processes and one scheduler, each emitting 400-byte stdout/stderr lines every 250 ms. This is a synthetic rendering/load fixture, not Laravel execution. The existing accepted Laravel output evidence remains separate.
- The visible transcript was sampled by querying mounted transcript row keys about every 100 ms. Actual median query spacing was 209 ms (p95 211 ms). This is a sampled visible-progression measurement, so its latency includes up to one sampling interval and it does not claim that every applied record was individually observed in the viewport.
- This was a delivery/lifecycle test, not a resource benchmark. The periodic DOM observer adds measurement traffic; its CPU and RSS observations are not used for resource acceptance. No 60-minute campaign or memory optimization was repeated.

Two preliminary disposable-harness attempts were discarded: the first launched the bare Tauri executable without a usable bundled frontend, and the second reached active measurement but the harness reused an idle IPC client for its final identity assertion. The final run rebuilt the app with the normal optimized Tauri bundle command and used a fresh client for the final identity check. Neither preliminary attempt is treated as product acceptance evidence.

## Delivery results

| Measure | Result | Requirement |
| --- | ---: | ---: |
| Active measurement interval | 12.02 s | Focused short check |
| Project worker-source records admitted in interval | 2,942 | Reconcile by scoped cursor and sequence |
| Project scheduler records in same interval | 94 | Correctly excluded from the worker-source feed |
| Total project records committed across both sources | 3,036 | Matches the journal sequence interval 1,189–4,224 |
| Worker records applied to the desktop model | 2,942 / 2,942 | All matching scoped sequences applied |
| Journal admission → model-application p95 | 95.737 ms | ≤ 1,000 ms |
| Distinct mounted worker rows observed during sampling | 254 | A sample of visible viewport progression |
| Journal admission → first sampled visible-row p95 | 482.353 ms | ≤ 1,500 ms |
| `log.read` source-scoped retention gap | None | Explicitly checked |
| Capture-gap rows / known omitted summaries / unknown interruptions | 0 / 0 / 0 | Reported independently from delivery |

The phase's global committed count decomposes into 2,942 worker-source records plus 94 scheduler-source records. Exact records returned by the worker-scoped cursor pages matched the worker admission trace and all were present in native model-application acknowledgements. Sequence gaps caused by the other source are therefore intentional filtering, not loss. The journal retention boundary was sequence 128, before the measured start checkpoint (1,188), so this phase had no retention gap. The initial “recent excerpt” notice described the deliberate recent-start behavior; it was not a retention warning.

The phase-boundary counter in the benchmark observed 2,938 acknowledgements before its 12.02-second sampling cutoff. The remaining four records admitted in that interval were acknowledged immediately after the cutoff and before final reconciliation; their measured admission-to-ack times are included above. No records remained unapplied at reconciliation. This short run closes only its measured interval and does not retrospectively reconcile every record from the separate hour-long resource campaign.

## Reopen recovery

The native window was minimized for 2.007 seconds while the daemon continued output. The captured worker-scope checkpoint at hide was `4736`. After showing the window, the feed returned to healthy `Live` state and the model applied through checkpoint `4928` in 0.792 seconds. All 31 worker and one scheduler process identities and generations matched their pre-hide values. This is within the five-second retained catch-up requirement and shows that the hidden interval's backlog was applied without changing process custody.

## Reliability and resource gates

PR #38's Dashboard recovery correction and the previously completed 3,600.02-second continuously active Logs resource campaign are accepted. The earlier campaign with approximately 23m09s of inactive Logs time remains preserved as a failed campaign. The initiating cause of that historical Dashboard freshness interruption is still unknown; this short delivery check does not establish that the watchdog caused or fixed it. The finite campaign does not prove absence of long-term memory leaks. No new resource campaign was performed here.

## Owner-run native interaction checklist

The automated tests cover bounded excerpt/virtualization state and the scripted native run covers minimize/reopen and checkpoint catch-up. The following physical interaction and screen-reader items remain unverified. On a populated live transcript, please record pass/fail and any notes for each:

1. Scroll older output with trackpad momentum; confirm incoming lines do not steal the reading position.
2. Drag the physical scrollbar while output arrives; confirm the reading anchor remains stable and display eviction is explained.
3. Scroll by keyboard, then return to bottom; confirm the lost-anchor notice clears only when the position is resolved.
4. Switch Compact ↔ Show all retained rows while paused and while output arrives; confirm the row anchor and Pause state remain stable.
5. Exercise Pause, manual Refresh while paused, and Resume; confirm no hidden live updates are presented as current while paused.
6. Select and copy text across multiple rows, including wrapped output; paste into a plain-text editor and confirm text and line boundaries.
7. Verify keyboard focus order and focus retention through the Logs controls and scope selection.
8. Use VoiceOver to navigate the transcript, row attribution, continuity notices, and controls. Do not mark accessibility as passed based only on DOM attributes or keyboard checks.

Run in both light and dark appearance at the normal window size; repeat any layout-sensitive issue at the 720 × 460 pt minimum. Preserve screenshots or notes with the review evidence.
