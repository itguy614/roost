# Project Diagnostics verification

Production source at `aab677b140129fd332ef3f1c062566f1f0be755d`. Signed native Apple Silicon macOS build. The ordinary captures use `3bb0a73`, before tightening the excerpt cap. The final workload captures and measurements use `aab677b`. Both builds use the same diagnostics UI.

| State | Light | Dark |
| --- | --- | --- |
| Worker output snapshot | [Normal](light-logs.png) | [Normal](dark-logs.png) |
| Scheduler stderr filter | [Normal](light-scheduler.png) | [Normal](dark-scheduler.png) |
| Stored worker crash, retained stderr | [Normal](light-crash.png) | [Normal](dark-crash.png) |
| Crash report at 720 × 460 pt | [Minimum](light-crash-minimum.png) | [Minimum](dark-crash-minimum.png) |
| Disconnect with retained output timestamp | | [Minimum](dark-stale-minimum.png) |
| High-volume capture at the desktop cap | [Normal](light-noisy.png) | |

A native WebView driver opened the production desktop over a real isolated daemon and CLI with executable integration fixtures. It confirmed source and stderr filtering, credential redaction, crash report detail and focus return to the report entry, and stale output followed by an empty snapshot after daemon reopen. At minimum size, crash facts and retained output share the scrollable pane. Manual VoiceOver remains open.

The bounded-load comparison samples Dashboard and visible Diagnostics in fresh GUI processes with the same daemon and 32 running fixture workers. Each worker emits a stdout and a stderr line with roughly 400 bytes of text four times per second. All 32 workers stayed running throughout. After navigation the native driver was disarmed. The sampling client queried `daemon.status` every half second. CPU is expressed as a percentage of one logical core. RSS is peak sampled resident memory. Worker, guardian and helper totals are outside these process measurements. The Dashboard-to-Diagnostics difference includes selecting a project.

[Initial cap data](measurements-initial-cap.json) · [Final cap data](measurements.json)

## Independent review follow-up

Production source at `49a72fbd0190e04676d6375ae7e8fa713cfeba7e`. The app was built with `npm run tauri -- build --bundles app`, ad-hoc signed, and passed strict signature verification on Apple Silicon macOS 26.6.2. Frontend type checking, ESLint, and all 112 Vitest tests passed.

### Stability check

One daemon, one GUI process and the same two profiles of 16 workers from the earlier trial. Each process emits roughly 400 bytes plus a prefix to each stream every 250 ms. To reproduce the fixture, start with `crates/roost-daemon/tests/fixtures/queue_worker.rs` and [apply the small noise fixture patch](stability/noisy-worker.patch). Build it with `rustc --edition=2024 -O`, register a disposable directory with an `artisan` file containing `graceful`, and use the fixture binary as the PHP launch override. Give both enabled profiles the `database` connection, ordered queues `critical,default`, 16 instances, one-second graceful stop and no crash restart. Use a private daemon state directory and launch Roost with that same state directory.

Select the project and sample Overview for 60 s, active Diagnostics for 300 s, paused Diagnostics for 60 s, Overview for 60 s, and reopened Diagnostics for 60 s. Once per second, time `daemon.status` and `process.list` on one negotiated client and sample aggregate RSS and cumulative CPU time from `ps` for the test daemon, desktop host and its three WebKit processes. Assert running state and unchanged instance identity and generation for all workers on each sample. CPU and RSS measurements exclude fixture workers, guardians and the notification helper. Use one visible window and verify that active log timestamps advance and the paused timestamp stays fixed.

The native test driver performed navigation between phases. Its repeating timer was invalidated for each sampling interval and re-armed only after the interval. A passive DOM visibility listener checked for visibility changes. The first trial was discarded when another application occluded the diagnostics window and automatic reads stopped. The repeat held the fixture window above other windows at the native floating window level and checked continuous document visibility. This was a test-driver setting.
| Phase | Duration | Daemon CPU / peak RSS | GUI host CPU / peak RSS | WebKit CPU / RSS start → end (peak) | Status / process-list p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Overview | 60 s | 2.05% / 13.83 MiB | 0.13% / 102.23 MiB | 0.95% / 131.70 → 136.59 (136.59) MiB | 1.086 / 4.128 ms |
| Diagnostics active | 300 s | 2.21% / 22.98 MiB | 0.27% / 114.30 MiB | 1.46% / 148.08 → 393.41 (393.44) MiB | 0.847 / 4.496 ms |
| Diagnostics paused | 60 s | 1.97% / 23.02 MiB | 0.13% / 114.39 MiB | 1.10% / 393.47 → 393.09 (393.52) MiB | 1.119 / 3.839 ms |
| Overview return | 60 s | 2.16% / 23.03 MiB | 0.13% / 114.36 MiB | 0.87% / 393.64 → 393.84 (393.84) MiB | 0.82 / 3.796 ms |
| Diagnostics reopened | 60 s | 2.26% / 23.03 MiB | 0.32% / 115.45 MiB | 1.61% / 395.16 → 395.53 (395.53) MiB | 0.763 / 3.535 ms |

Active Diagnostics WebKit RSS at entry and each minute was 148.08 → 247.98 → 377.80 → 387.45 → 390.77 → 393.41 MiB.

All 32 workers retained their identity and generation across all 545 samples. No visibility transitions were recorded. Active and reopened log timestamps advanced, and the paused timestamp stayed fixed.

[One-second sample files and summary](stability/)

The first minute after reopening rose about 1.7 MiB above the previous Overview and about 2.1 MiB above the five-minute active peak. The second entry stayed near the previous high-water mark, with a small additional increase. The active sample slowed from a large initial rise to an increase of 2.64 MiB during its last minute. Pausing and returning to Overview kept most of those resident pages. This pattern is consistent with a warm WebKit working set and retained allocations. RSS alone cannot identify allocator ownership or establish longer-run stability. The roughly 259 MiB higher peak over the initial Overview baseline remains a tracked GUI cost. The excerpt budget stayed at 128 summaries and 64 KiB.

An intermediate trial finished the 300-second active interval with all workers intact and a 411.94 MiB WebKit peak. Its driver timed out at the transition to Pause. That run is kept as [an additional active-only observation](stability/earlier-active-driver-timeout.json). The completed run used an explicit wake signal to re-arm the driver after each sample interval.

### Native interactions

The optimized app used a real private daemon and fixture workers. The WebView driver closed the native window and invoked the AppKit reopen callback on the same GUI process. A local test relay held one real automatic log reply until Pause and counted requests. It verified preservation of the displayed excerpt and timestamp across the delayed reply and window reopening, exactly one read on explicit Refresh, clearing on source change, and automatic reads on Resume. The relay injected only the captured-empty crash-output case for that check. The unavailable and populated crash reports were read from the real daemon.

| State | Light | Dark |
| --- | --- | --- |
| Paused after window reopen | [Normal](follow-up/light-paused.png) · [Minimum](follow-up/light-paused-minimum.png) | [Normal](follow-up/dark-paused.png) · [Minimum](follow-up/dark-paused-minimum.png) |
| Captured-empty crash report | [Normal](follow-up/light-empty-crash.png) · [Minimum](follow-up/light-empty-crash-minimum.png) | [Normal](follow-up/dark-empty-crash.png) · [Minimum](follow-up/dark-empty-crash-minimum.png) |

At minimum size the empty-output message appears below the crash facts in the report's scrollable pane. Manual VoiceOver remains open.
