# PR #38 Dashboard recovery evidence

These sanitized traces were captured from the optimized native macOS app built from production code revision `8184e75d5715bed47cf3d2e5a15cd70fb3821753`. The measurement app included temporary control and lifecycle tracing in a disposable worktree. The JSON retains only synthetic request IDs, scope revisions, timestamps, outcomes, outstanding counts, visibility and freshness transitions. It excludes project identifiers, project paths, names, PHP output and cursor values.

## Controlled seven-second Dashboard delay

`dashboard-events-timeout-recovery.json` shows request 3 dispatched, its five-second deadline, the bounded retry (request 4) returning `busy` while the original invocation remains unsettled, request 3 settling late as timed out, and request 5 succeeding after capacity is available. The fresh snapshot restored the Dashboard to current state. Logs feed health moved from fallback/catch-up to Live during recovery.

## Minimize and reopen during a delayed request

`dashboard-events-hide-reopen.json` records request 6 in the old scope, native hide/visible transitions, request 7 in the new scope succeeding while request 6 remains outstanding, and request 6 settling later. A new Logs interest was accepted after visibility returned; feed health reached Live. The transcript disclosed the retained-journal expiration gap.

## Two permanently held requests

`dashboard-events-exhausted.json` shows requests 9 and 10 held concurrently, their deadlines, and the subsequent `refresh_skipped` event with `outstanding_limit`. There was no third Dashboard invoke. The native UI displayed the quit/relaunch guidance. The harness then quit and relaunched only the GUI, removed the injected hold, and verified a fresh Dashboard and Live Logs view.

The disposable harness's identity assertions passed before and after hide/reopen and GUI relaunch: worker process identities/generations and scheduler identity were unchanged. The daemon remained running. The successful full runner output and raw machine-local traces remain under `/private/tmp/roost-pr38-native-run`; this evidence directory contains only the sanitized frontend event traces.

This short test verifies the watchdog and GUI lifecycle behavior. It does not identify the cause of the earlier 60-minute Dashboard freshness interruption and does not pass the outstanding sustained Logs acceptance gate.

The separate repeated noisy Logs resource campaign is summarized in [stability-2026-12-14.json](stability-2026-12-14.json). It completed 3,600.02 seconds with no visibility interruption or feed transition away from Live after initial catch-up. See the main [verification report](../../../milestone-5-desktop-live-logs-verification.md) for the thresholds, comparison with the previously accepted matched Snapshot run, earlier failed campaign, and remaining delivery-latency and manual accessibility limitations.
