# Native Metrics and Alerts verification

Production source at `3a5d04b71e4c4ecbef70a79e9a0d30e3ed15f623`. Optimized ad-hoc signed Apple Silicon macOS 26.6.2 build. Strict signature verification passed.

| View | Light | Dark |
| --- | --- | --- |
| Process current | [Normal](native/light-process.png) · [Minimum](native/light-process-minimum.png) | [Normal](native/dark-process.png) · [Minimum](native/dark-process-minimum.png) |
| Incomplete raw history, above one CPU core, with gaps | [Normal](native/light-history.png) · [Minimum](native/light-history-minimum.png) | [Normal](native/dark-history.png) · [Minimum](native/dark-history-minimum.png) |
| Closed RSS episode with a charged attempt | [Normal](native/light-alert.png) · [Minimum](native/light-alert-minimum.png) | [Normal](native/dark-alert.png) · [Minimum](native/dark-alert-minimum.png) |
| Laravel queue current, including zero and unsupported | [Normal](native/light-queue.png) · [Minimum](native/light-queue-minimum.png) | [Normal](native/dark-queue.png) · [Minimum](native/dark-queue-minimum.png) |
| Queue history | [Normal](native/light-queue-history.png) · [Minimum](native/light-queue-history-minimum.png) | [Normal](native/dark-queue-history.png) · [Minimum](native/dark-queue-history-minimum.png) |

The test used the optimized production UI via a WebView driver, a private real daemon, 31 executable worker fixtures and one scheduler. Eight projects ran actual Laravel 13.43.0 queue probes through Herd PHP 8.4.28 against disposable read-only SQLite fixtures. The selected queue project showed one pending ready job, one confirmed empty queue and an unsupported sync queue. Native checks exercised Enter on the profile control, data-table disclosure, Raw/5 min toggling and alert detail focus return at both appearances. The history fixture seeded interleaved profiles and generations, a deliberate gap, and a finalized bucket into the disposable database. The daemon served those rows and real current process, queue and alert observations. The RSS episode and worker replacement were produced by a real controlled-RSS worker crossing a daemon threshold. At minimum size, some chart and episode details are reached by scrolling. Manual VoiceOver remains open.

## Matched resource observation

One GUI process traversed six sequential views, 22 seconds each. The driver was disarmed during sampling. The scope included the same 32 supervised processes and eight active Laravel queue probe projects. A client timed daemon status and paired process-list plus scheduler-status reads once per second. Each sample confirmed unchanged worker and scheduler identities. CPU is expressed as percentage of one logical core and RSS is peak sampled resident memory. Combined backend CPU uses the Mach timebase and includes daemon CPU, reaped children including Herd/PHP, and live guardian CPU. The long-running fixture workers, GUI, WebKit, and the sampling harness are separate. No notification helper or Redis was needed for this fixture.

| Phase | Daemon CPU / RSS | Reaped CPU | Guardian CPU | Backend CPU | Desktop host CPU / RSS | WebKit CPU / RSS | Status / paired process reads p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Project Overview | 1.43% / 13.48 MiB | 3.97% | 2.33% | 7.74% | 0.73% / 108.06 MiB | 1.00% / 137.98 MiB | 0.65 / 4.91 ms |
| Process current | 1.78% / 13.80 MiB | 4.26% | 2.66% | 8.70% | 0.59% / 108.98 MiB | 1.86% / 153.56 MiB | 0.87 / 5.77 ms |
| Dense process history | 1.88% / 14.48 MiB | 4.28% | 2.83% | 8.98% | 0.41% / 109.78 MiB | 1.00% / 159.45 MiB | 0.68 / 5.27 ms |
| Queue current | 1.90% / 14.36 MiB | 5.88% | 3.10% | 10.88% | 0.23% / 109.83 MiB | 1.04% / 162.09 MiB | 0.99 / 6.50 ms |
| Alert detail | 2.14% / 14.36 MiB | 3.98% | 3.09% | 9.21% | 0.14% / 109.84 MiB | 1.00% / 166.72 MiB | 1.63 / 6.12 ms |
| Hidden Process current | 1.80% / 14.73 MiB | 8.54% | 3.18% | 13.52% | 0.04% / 110.12 MiB | 0.32% / 167.38 MiB | 1.11 / 8.01 ms |

Across 132.05 sampled seconds, backend CPU averaged 9.84% of one core. The hidden phase exceeded the 12% working envelope at 13.52%. In that phase one queue round corresponded with approximately 1.46 CPU seconds added to reaped children over two one-second intervals. Nearby rounds added about 0.42–0.47 seconds. PHP provider cache expiry is a possible contributor because this round occurred near the cache refresh timescale. The run did not trace resolver starts, so the cause remains unverified. The GUI and WebKit CPU fell in the hidden phase. The separate first run measured a 172.81 MiB peak WebKit RSS during Alerts and the hidden phase. Both short runs stayed below the earlier noisy Logs high-water mark. Issue #7 still tracks longer-run Diagnostics memory.

Time from app process launch to a populated Dashboard was 0.49 s in light mode and 0.49 s in dark mode in the visual pass. The matched resource pass measured 0.55 s in light mode.

[Raw resource samples](resource-samples.json) · [Phase summary](resource-summary.json) · [Milestone 6 release-readiness tracking](https://github.com/itguy614/roost/issues/7)

## Reproduction

Build the daemon with `cargo build --release --workspace --locked`. Build the desktop from `apps/desktop` with `npm run tauri -- build --bundles app`. Follow the [process fixtures](https://github.com/itguy614/roost/blob/3a5d04b/docs/process-metrics.md#cli-demonstration), [Laravel fixture setup](https://github.com/itguy614/roost/blob/3a5d04b/docs/queue-metrics.md#validation-and-cost-reproduction), and [RSS fixture and threshold setup](https://github.com/itguy614/roost/blob/3a5d04b/docs/alerts-and-events.md#disposable-cli-demo) against a private state directory. Configure 16 and 15 workers in two profiles and start them and the scheduler; enable eight disposable Laravel 13.43.0 projects for queue probes. Select the supervised project, and use Overview, Metrics / Processes, and History with the larger profile. Page until the 512-row cap to demonstrate partial coverage. Inspect an owned alert and switch to the queue project's Metrics / Queues for real pending, zero and unsupported observations. Close the window and reopen the same process. For resource accounting, use the `proc_pid_rusage` helper in `scripts/benchmark-queue-metrics.py` for daemon and guardian CPU, and sample host and WebKit RSS and CPU separately. Leave the selected screen untouched during the interval.
