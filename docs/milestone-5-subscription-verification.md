# Milestone 5.3 durable feed verification

## Fixture and command

The optimized daemon ran on an Apple M4 Pro with macOS 26.6.2. The fixture used 31 worker processes and one scheduler under their normal guardians. Eight opted-in Laravel 13.43.0 projects each exercised 16 database and 16 Redis queue selectors. The controller read daemon status, workers, scheduler and queue current every 400 ms using ordinary IPC. Each phase lasted 60 seconds. CPU is a percentage of one logical core. Combined CPU includes the daemon, reaped subprocesses including Herd and PHP, live guardians and Redis. The supervised fixture applications are not included in backend CPU.

```sh
cargo build --release --workspace --locked --offline
python3 scripts/benchmark-subscriptions.py \
  --daemon target/release/roost-daemon \
  --laravel-vendor /absolute/path/to/laravel/vendor --seconds 60
# Add --reverse to repeat in reverse order with a fresh daemon.
```

Ordinary mode used two feeds for events and raw process metrics. Saturated mode added raw queue metrics and finalized process rollups, then checked that a fifth request was rejected. Blocked mode kept three consuming feeds and repeatedly opened an unread metrics replay. Replay was seeded in the disposable fixture so a blocked reader did not depend on the live sample rate. The script checks that all 32 process identities and generations remain unchanged in each phase.

## Forward run

| Phase | Daemon CPU | Reaped child CPU | Guardian CPU | Redis CPU | Combined CPU | Peak daemon RSS | IPC p95 | Successful frames | Feed reads | Sequence positions ≤ | Write deadlines |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero feeds | 2.85% | 4.92% | 2.82% | 0.11% | 10.71% | 14.22 MiB | 3.75 ms | 0 | 0 | 0 | 0 |
| Ordinary | 2.82% | 4.82% | 2.78% | 0.11% | 10.53% | 14.47 MiB | 3.59 ms | 40 | 40 | 960 | 0 |
| Saturated | 3.06% | 6.74% | 2.81% | 0.11% | 12.73% | 14.64 MiB | 4.46 ms | 61 | 108 | 1,440 | 0 |
| Blocked | 3.38% | 5.04% | 2.89% | 0.11% | 11.42% | 14.20 MiB | 4.14 ms | 59 | 105 | 11,744 | 10 |

Frame counts cover successful update writes, including heartbeats and empty checkpoints. Feed read counts exclude initial handshake and watermark reads. Sequence positions count the maximum width of each planned scan, even when the item limit stops SQLite earlier. Zero subscriber reads and all ten blocked-reader deadlines were verified. Each phase completed 600 ordinary requests. The saturated phase exceeded the 12% combined budget and logged one `queue metric batch could not commit` warning at 20:03:01 UTC. The warning omits the underlying error. The measured data cannot attribute it to a feed read. The larger CPU delta was in reaped subprocesses. The PHP cache expiry is a possible contributor and requires separate evidence before attribution.

The forward run preceded the addition of the explicit numeric checkpoint field and the final lifecycle wake hook coverage. The reverse run uses the final wire shape. A final guard for a database whose allocation head moves backward was verified in tests after the measurements.


## Reverse run

| Phase | Daemon CPU | Reaped child CPU | Guardian CPU | Redis CPU | Combined CPU | Peak daemon RSS | IPC p95 | Successful frames | Feed reads | Sequence positions ≤ | Write deadlines |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Blocked | 3.15% | 5.07% | 2.78% | 0.11% | 11.12% | 14.83 MiB | 3.71 ms | 55 | 105 | 11,016 | 10 |
| Saturated | 3.21% | 4.91% | 2.83% | 0.12% | 11.07% | 14.88 MiB | 6.06 ms | 62 | 109 | 1,472 | 0 |
| Ordinary | 3.12% | 6.75% | 2.84% | 0.11% | 12.83% | 14.92 MiB | 4.51 ms | 38 | 40 | 960 | 0 |
| Zero feeds | 2.96% | 5.08% | 2.77% | 0.11% | 10.92% | 14.92 MiB | 4.23 ms | 0 | 0 | 0 | 0 |

Each phase again completed 600 ordinary requests. All 32 process identities and generations remained unchanged in both runs. Both saturated and blocked modes rejected a fifth subscription. Both blocked phases released all ten unread sessions on the write deadline. Zero-subscriber phases had zero feed reads. The queue commit warning did not recur in the reverse run.

Daemon RSS and ordinary IPC stayed within the 50 MB and 100 ms p95 targets. The 12% combined CPU gate remains open. Both excursions occurred in the third phase, with 6.74% and 6.75% reaped child CPU and roughly 3.1% daemon CPU. Saturated admission moved from 12.73% to 11.07% when run earlier, while ordinary subscriptions moved from 10.53% to 12.83% when run third. The result warrants workload-phase investigation alongside the existing resource follow-up. These measurements include queue polling in every phase and do not remeasure the separate queue-disabled CPU budget.

Physical sleep/wake, Intel, minimum supported macOS, launchd, and multi-day retention and storage recycling remain release checks. [Issue #7](https://github.com/itguy614/roost/issues/7)
