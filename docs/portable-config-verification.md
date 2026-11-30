# Portable configuration backend verification

This evidence supplements the [portable configuration contract](portable-config-proposal.md) for [PR #27](https://github.com/itguy614/roost/pull/27). The review follow-up exercises the production daemon on Apple Silicon macOS through its Unix socket and guardian. Test workers and the scheduler use a deterministic PHP executable fixture.

| Regression | Verified behavior |
| --- | --- |
| Attached ownership matrix | With the source unchanged, missing or invalid, display-name, preferred provider, worker creation/edit/live edit/scale/restart policy, scheduler configuration and project watch writes conflict, leaving the saved snapshot intact. Group add/remove, autostart, notifications and alert-rule changes remain local. Local PHP override changes require worker and scheduler cleanup. Worker and scheduler lifecycle commands still work. |
| Retirement and lineage | A genuinely charged threshold restart creates rules, a notification event, an episode, a cooldown and a restart-attempt row. Removing the portable key disables the profile and preserves those records. Renaming the key with the same display name adds a different UUID. The new profile starts independently with no copied alert policy. Restoring the original key restores its UUID and policy. Disabled retired profiles do not contribute to launch eligibility or active capacity. After detachment, explicitly re-enabling the worker and scheduler clears their own retirement markers and preserves their UUIDs and history. |
| Native watcher | Under an enabled `**/*.json` rule and `on_change` worker policy, an in-place manifest edit and atomic replacement leave process identity, generation and saved configuration unchanged across a three-second observation. Editing an ordinary watched JSON file then replaces the process, confirming native watch and restart delivery. |

## Reproduction

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline -- --test-threads=4
cargo test --locked --offline -p roost-daemon --test worker_ipc portable_config:: -- --test-threads=2
cargo test --locked --offline --release -p roost-daemon --test worker_ipc \
  measure_portable_config_during_full_worker_supervision -- --ignored --test-threads=1 --nocapture
```

Use four test threads for the repeatable workspace reference and run performance measurements separately. An isolated or two-thread run helps diagnose concurrency-related failures. The existing simultaneous-breach test has intermittently counted two charges where the assertion requires one. The investigation in [Milestone 6 issue #7](https://github.com/itguy614/roost/issues/7) will distinguish genuinely simultaneous breaches from staggered fixture observations or incorrect charge handling. It will compare per-generation sample and streak timing, episode and charge ordering, and SQLite contention. Assertions and timeout budgets are unchanged.

Formatting and strict Clippy passed. Two consecutive four-thread workspace runs passed 107 tests each, including all five portable-config regressions and the simultaneous-breach test. Each run emitted one generic process-metrics warning and one generic resource-alert evaluation warning. Those warnings still lack enough diagnostic detail to assign a cause. The ignored resource test passed separately in release mode.

## Optimized daemon comparison

The disposable fixture holds 128 total profiles (32 current and 96 retired) and a 32,704-byte manifest. A separate project runs 32 workers at the daemon's full capacity. Each phase measures 12 seconds with a separate IPC client requesting `daemon.status` and `process.list` at 10 Hz and deliberately replacing one worker. Each apply alternates a worker option, so all 32 current profiles and the mutation receipt are written. The edited project stays stopped throughout. Queue polling is disabled. CPU is the daemon's process CPU-time delta divided by wall time. RSS is sampled once a second and at the phase boundaries. Neither includes guardians, fixture workers or the load driver.

Measured on an Apple M4 Pro with macOS 26.6.2 (25G83) and Rust 1.96.0. All timings are client-observed round trips on persistent Unix-socket connections.

| Phase | Daemon CPU, one core | Peak sampled RSS | `daemon.status` p95 | `process.list` p95 | Worker replacement observed |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline, no config traffic | 4.00% | 15.16 MiB | 0.34 ms | 3.86 ms | 201 ms |
| Deliberate edits, reads roughly once a second, 3 applies | 5.91% | 17.95 MiB | 0.33 ms | 9.36 ms | 300 ms |
| Sustained traffic, 172 read pairs and 23 applies | 22.16% | 19.25 MiB | 0.39 ms | 3.19 ms | 198 ms |

| Method | Deliberate edits n | p50 / p95 / max | Sustained traffic n | p50 / p95 / max |
| --- | ---: | ---: | ---: | ---: |
| `config.get` | 12 | 13.44 / 18.31 / 18.31 ms | 172 | 8.81 / 15.55 / 21.11 ms |
| `config.validate` | 12 | 13.31 / 23.96 / 23.96 ms | 172 | 7.15 / 14.78 / 20.42 ms |
| `config.apply` | 3 | 11.63 / 14.38 / 14.38 ms | 23 | 10.46 / 13.02 / 16.36 ms |

Each phase completed 120 read pairs. No request timed out, no worker other than the selected instance changed identity or generation, and the configuration project launched no processes. The largest observed status round trip was 1.46 ms and the largest process-list round trip was 11.52 ms. A deliberate replacement completed in every phase. An earlier benchmark attempt stopped when the first write in the next phase reused the previous phase's final value and correctly returned `unchanged`. The workload now reads the live saved option at each phase boundary and always applies a substantive change.

This comparison shows prompt supervision and IPC during a short burst of worst-size config work. Both edit phases temporarily exceeded the 5% core daemon working envelope while the baseline stayed within it. This is foreground processing under deliberately repeated near-limit requests. The measured sustained traffic is costly and supports keeping configuration inspection on demand. Use the existing queue and backend workload benchmarks for steady-state resource acceptance.
