# Desktop subscription verification

## Optimized native workload

Apple M4 Pro on macOS 26.6.2. The app was built with the embedded frontend and ad hoc signed. The supervisor fixture used 31 workers and one scheduler. Eight real Laravel 13.43.0 projects used opted-in database queue probes at the existing cadence. Composer reported an advisory on the allowlisted framework tag. The install was isolated to the disposable, CLI-only fixture. The native driver was disarmed during each measured interval. The comparison used the previous daemon without subscription capabilities and a separate stopped project, so its read cadence is comparable and its CPU costs reflect a different workload.

| Phase | Seconds | Active subscriptions | Desktop ordinary IPC connections | Canonical Diagnostics reads | Feed frames | Bridge notifications | Max outstanding notifications | Ordinary IPC p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Active process | 24 | 1 | 8 | 4 | 13 | 12 | 1 | 5.36 ms |
| Quiet process | 24 | 1 | 6 | 2 | 13 | 0 | 0 | 5.72 ms |
| Latest Alerts | 24 | 1 | 5 | 1 | 1 | 0 | 0 | 5.99 ms |
| Hidden process view | 16 | 0 | 0 | 0 | 0 | 0 | 0 | 5.77 ms |
| Quiet project with older daemon | 24 | 0 | 11 | 4 | 0 | 0 | 0 | 0.67 ms |

Ordinary desktop connections count canonical and Dashboard reads, plus three unsuccessful subscription capability negotiations in the older-daemon phase. The benchmark's separate controller connection issued one ordinary latency sample every half-second. For the supervised workload a sample pairs daemon status with process and scheduler reads and validates identities. The older-daemon latency sample uses daemon status alone. The observed desktop maximum was one stream. Quiet Diagnostics handled 13 filtered or control frames without any new bridge notification in the measured interval and made two canonical reads instead of four.

| Phase | Daemon CPU / RSS | Guardians CPU | Reaped subprocess CPU | Combined backend CPU | GUI host CPU / RSS | WebKit CPU / RSS |
| --- | --- | ---: | ---: | ---: | --- | --- |
| Active process | 1.79% / 14.06 MiB | 1.75% | 3.98% | 7.52% | 0.21% / 108.89 MiB | 1.21% / 154.70 MiB |
| Quiet process | 1.64% / 14.06 MiB | 1.79% | 5.69% | 9.11% | 0.08% / 108.80 MiB | 0.58% / 159.31 MiB |
| Latest Alerts | 1.61% / 14.13 MiB | 1.78% | 3.89% | 7.29% | 0.08% / 108.97 MiB | 0.58% / 162.30 MiB |
| Hidden process view | 1.65% / 14.58 MiB | 1.81% | 5.86% | 9.32% | 0.00% / 109.72 MiB | 0.13% / 173.94 MiB |
| Quiet project with older daemon | 0.43% / 10.38 MiB | 0.00% | 0.00% | 0.43% | 0.21% / 107.95 MiB | 0.71% / 130.22 MiB |

CPU is a percentage of one logical core. Darwin process counters separate daemon self, live guardian self, and reaped children including Laravel queue probes and PHP resolution. The subprocess column does not separate Herd from PHP. RSS is sampled peak summed by component for the matched PIDs. The supervisor workload stayed within the measured 12% combined backend, 50 MB daemon RSS and 100 ms ordinary IPC p95 envelopes. Two generic queue commit warnings were logged, once near fixture warm-up and once between measured intervals. Their cause remains unconfirmed. The prior phase CPU excursions and Diagnostics WebKit memory remain release follow-ups. The maximum observed WebKit RSS in this run was 173.94 MiB while hidden.

The daemon reported session closure approximately 0.09 ms after the native visibility transition in the three sampled checks for minimize with stalled WebView, application hide and window close. Native logs measured local release at 0.071, 0.077 and 0.077 ms respectively. A separate stalled interval produced three frames and one notification. Resigning key status left the socket open. Across measured phases, all 32 worker and scheduler identities and generations were stable. An independent disposable two-process smoke held the daemon briefly, switched projects during recovery, and verified the same worker and scheduler identities after reconnection.

The first measurement harness controller hit the existing five-second ordinary IPC idle timeout while driving window transitions. The hidden measurement continued with a fresh controller against the same running fixture. The optimized app and resource phases used the same implementation.

## Screenshots and accessibility

The capture fixture used injected retention and lineage boundaries in its own disposable SQLite database. The eight native screenshots cover both messages in light and dark at 1016 × 670 and 720 × 460 points. Visual inspection found the warnings, dashboard navigation and Refresh visible at minimum width. At minimum height the table continues below the viewport in the existing scrollable area. Focus remains visible and an automated test verifies selected alert details and focus across updates. Manual VoiceOver remains open.

The production main JavaScript chunk was 667.37 kB minified. Vite's existing chunk-size warning remains enabled. Platform and extended reliability acceptance remains in Milestone 6.

[Native screenshots and measured phase data](https://github.com/itguy614/roost/tree/eb9d157) · [Milestone 5 tracking](https://github.com/itguy614/roost/issues/6) · [Milestone 6 tracking](https://github.com/itguy614/roost/issues/7)
