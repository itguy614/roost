# PR #36 native verification

## Repeat the comparison

Use an optimized daemon built at `f6d274e` for the existing-capture baseline and an optimized daemon from this branch for the candidate. The script creates separate state for each phase, compiles an executable worker fixture, starts a private local Redis socket and optionally bootstraps eight disposable Laravel projects using the supplied Composer vendor directory. It uses synthetic diagnostics. Use a standalone vendor directory with the verified Laravel framework version and no application-specific Composer autoload entries.

```sh
git worktree add --detach /tmp/roost-log-baseline f6d274e
CARGO_TARGET_DIR=/tmp/roost-log-baseline-target cargo build --release --locked -p roost-daemon \
  --manifest-path /tmp/roost-log-baseline/Cargo.toml
cargo build --release --locked -p roost-daemon -p roost-cli
python3 scripts/benchmark-live-logs.py \
  --baseline /tmp/roost-log-baseline-target/release/roost-daemon \
  --candidate target/release/roost-daemon \
  --laravel-vendor /absolute/path/to/laravel/vendor --seconds 30
```

Each measured phase ran on arm64 macOS 26.6.2 with 30 noisy workers, one quiet worker and one quiet scheduler. Each noisy worker writes four short lines to each pipe per 100 ms. The quiet processes each write one line every 500 ms in a separate project. The eight Laravel 13.43.0 projects each use 16 database and 16 Redis selectors and wait for fresh observations before timing. The first setup attempt using an application’s vendor tree failed the freshness gate. The reported run used a disposable Composer install of the exact already-allowlisted framework release. Composer flagged an advisory for that version. The single advisory exception was confined to the isolated fixture.

CPU percentages are fractions of one logical core. Backend CPU includes the daemon, live guardians, Redis and reaped daemon children including probe and provider subprocesses. The script reports the CPU of the supervised workload children separately. The CPU accounting was checked against `getrusage` on a controlled child. IPC p95 samples alternate a status request and the three-request identity check. Each identity check includes the full process start identity, instance and generation. Journal totals include warm-up and graceful shutdown. Publication time covers FIFO insertion, eviction and accounting after acquiring the journal lock. Session scans and frames are measured during the subscriber phase.

## Measured results

| Phase | Daemon CPU | Guardians | Probe and reaped child CPU | Redis | Combined backend | Peak daemon RSS | Status / identity-check p95 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Existing capture | 4.02% | 2.80% | 4.62% | 0.12% | 11.56% | 14.84 MiB | 9.24 ms |
| Journal, zero subscribers | 3.50% | 2.49% | 5.06% | 0.09% | 11.14% | 16.11 MiB | 7.85 ms |
| Journal, active reader | 3.65% | 2.06% | 5.27% | 0.08% | 11.07% | 16.34 MiB | 8.20 ms |
| Journal, blocked readers | 3.64% | 2.38% | 5.16% | 0.09% | 11.27% | 16.14 MiB | 7.53 ms |

The candidate phases stayed within the 12% combined CPU, 50 MB daemon RSS and 100 ms IPC p95 envelopes. Each phase recorded 150 timed observations. All 31 workers and the scheduler stayed running with the same identities and generations. The workload processes themselves consumed 5.62%, 5.13%, 4.26% and 4.99% respectively.

| Journal phase | Summaries admitted | Summaries omitted at ingress | Entries evicted | Publication time / passes | Retained text / total accounted allocation | Feed scans / positions visited | Frames written / deadlines |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Zero subscribers | 53,862 | 55,576 | 76,604 | 8.42 ms / 456 | 828,326 B / 1,287,078 B | 0 / 0 | 0 / 0 |
| Active reader | 54,856 | 55,072 | 78,094 | 13.61 ms / 456 | 828,326 B / 1,287,078 B | 1,795 / 55,436 | 1,797 / 0 |
| Blocked readers | 54,030 | 55,576 | 76,856 | 7.57 ms / 458 | 828,888 B / 1,287,640 B | 4 / 135 | 0 / 4 |

The active reader decoded 35,880 output summaries and 17,940 capture-gap entries in 1,795 data frames. The two remaining frames were heartbeats. Each of four unread connections reached the five-second write deadline and released admission for the next connection. The first bounded quiet-scope page contained a heartbeat from the quiet worker and from the scheduler in every candidate phase. Zero unknown capture interruptions were observed in this fixture. Separate tests cover both a pipe read interruption and an inherited writer holding a pipe open after exit.

The trial cap omitted approximately half the generated summaries under this intentionally noisy workload. Ingress markers account for those omissions. FIFO eviction counts entries, including gap markers. The short workload supports keeping the approved trial caps for backend review. It leaves the quality of the retained excerpt under real applications and the desktop’s rendered memory budget for the next review.

### Performance investigation

The first active implementation ran at 19.33% combined CPU. Avoiding a SQLite connection per journal frame reduced the rerun to 14.57%. The final implementation validates the project when opening a stream and rechecks after a committed project removal invalidates that check. Dedicated and polling log reads still share the existing bounded blocking permits. Serializing typed rows directly and sending the exact pre-encoded frame brought the active run to 11.07%. The final measured windows contained no daemon warnings. An earlier run logged two queue metric commit warnings and an alert-evaluation warning during warm-up. The causes remain unverified. [Existing privacy-safe diagnostics and resource investigation](https://github.com/itguy614/roost/issues/7)

## Memory accounting

- The retained budget includes 4,096 entries, each 112 bytes on the tested architecture, plus at most 2 MiB of allocated summary text. The entry struct holds scope, attribution and enum data inline. This puts the journal payload and entry capacity at at most 2.44 MiB before allocator bookkeeping and the fixed journal object. The trace reports the actual ring and string capacities.
- Staging holds one 256-entry allocation and at most 128 cloned summary strings of 512 bytes each, about 92 KiB before allocator bookkeeping. String ownership transfers into the journal on publication. The per-slot output rings and capture buffers already existed and are measured in the daemon RSS baseline.
- Four shared feed-read permits bound simultaneous scans and page preparation. A scan copies no more than 33 typed rows and 16,896 text bytes under the journal lock. Typed rows, the candidate page and temporary serialized bytes can coexist during packing. These allocations are bounded by the same 33-row input and per-line size. Streaming writes reuse the encoded frame. Polling converts its single accepted page to a JSON-RPC response. No serialization or socket write holds the journal or supervisor lock.
- At most one log subscription and at most 32 total IPC sockets can hold one pending response per connection. A pending log frame body is at most 32 KiB, at most 1 MiB total across sockets even if ordinary clients all request log pages. The JSON object and encoded response can temporarily coexist, and allocator capacity and kernel socket buffers add overhead. Socket writes use the existing deadline. These are component bounds. Peak daemon RSS includes their actual contribution, allocator behavior and the rest of the daemon.

The run does not establish a long-term WebKit memory ceiling. Desktop log delivery and display are a separate review, including the 20% incremental WebKit RSS reduction target, five-minute matched active phases, and repeated-entry checks. Physical sleep/wake, Intel macOS, minimum macOS and launchd release gates remain open. [Milestone 6 release readiness](https://github.com/itguy614/roost/issues/7)

## Automated checks

- `cargo fmt --all -- --check`, `git diff --check` and `cargo clippy --workspace --locked --offline --all-targets -- -D warnings` passed.
- The workspace suite used `cargo test --workspace --locked --offline --no-fail-fast -- --test-threads=4`. The final four-thread rerun reported 136 passed, zero failed and one ignored. All log-specific regressions passed in every completed run. They cover mixed capture, exact omissions, unknown interruptions, staged ordering after supervisor unlock, retained terminal attribution, legacy snapshots, scoped cursor and boot-lineage checks, byte-limited paging, filtered progress, replay/live handoff, bounded live catch-up, duplicate recovery, reader timeout, unsubscribe and project removal.
- The CLI smoke used a disposable native daemon and project to confirm recent and resumed reads for both sources and the legacy worker snapshot command.
- The first workspace run stopped in `resource_episode_is_durable_and_manual_stop_cancels_further_restart` while the worker was still stopping at the test deadline. That test passed in the later workspace run. The next run reported 135 passed, one failed and one ignored. `contended_alert_commit_keeps_lifecycle_responsive_and_rolls_back_charges` received SQLite busy while reading scheduler status. The busy response also reproduced in an isolated candidate run. The four-thread native worker suite on `f6d274e` reported 44 passed and one ignored, and its isolated contention test passed. The cause remains unverified. These tests and their deadlines were unchanged. [Milestone 6 reliability gate](https://github.com/itguy614/roost/issues/7)

## Independent review follow-up

### SQLite contention

The focused comparison used the same unchanged native test fixture on baseline `f6d274e` and reviewed candidate `fcf770a`. Each invocation ran the exact test alone on a fresh daemon and fixture DB. Eight pairs ran serially on the same arm64 Mac with the same Rust build profile, alternating which revision ran first. Run this command in each checkout to reproduce the fixture.

```sh
cargo test --locked --offline -p roost-daemon --test worker_ipc \
  contended_alert_commit_keeps_lifecycle_responsive_and_rolls_back_charges \
  -- --exact --nocapture --test-threads=1
```

| Revision | Passed | SQLite busy | Affected IPC |
| --- | ---: | ---: | --- |
| Baseline | 7 | 1 | `process.list` |
| Reviewed candidate | 6 | 2 | `process.list`, `scheduler.status` |

Temporary instrumentation in separate checkouts recorded call sites, process-local connection identifiers, operation, elapsed ordering and SQLite result and lock codes. It omitted bind values, project data, credentials and paths supplied to SQLite. Both revisions exhibited this order.

1. The fixture's external SQLite reader starts a transaction and retains a shared lock. The daemon's existing process-metrics connection attempts to commit the sample transaction from `Store::save_process_samples`. Its commit times out with `SQLITE_BUSY` and the connection is observed in SQLite's pending lock state.
2. While the commit is pending, a fresh status connection cannot acquire a shared lock. Both affected status RPCs begin by calling `Store::get_project`. The caller-refined trace identifies its project existence read on the baseline, failing at both statement preparation and stepping across attempts. The initial traces capture `sqlite3_step` returning busy in the common single-row read helper on the candidate, during the process-metrics commit.
3. The write connection rolls back and releases the lock. Traces also show the staged alert transaction timing out and rolling back separately. The captured status failures overlapped the process-sample commit.

In one baseline trace, the read reported busy 59.4 ms after entry to the process-sample commit, and the writer reported busy with a pending lock at 62.1 ms. In one candidate trace, the corresponding times were 60.7 ms and 62.5 ms. After refining the probe to record the SQLite error before inspecting lock state, a second six-pair pass reproduced two baseline failures and zero candidate failures. The instrumented passes are diagnostic observations.

The unchanged comparison confirms the failure predates the journal. The fixture starts zero log subscriptions and issues no log reads. The journal's capture and publication add no SQLite operation to this workload. The paired runs do not establish a candidate increase in contention. The tracing changed timing and was used to attribute operations, not to estimate a failure rate. No database behavior, test assertions, deadlines or retry policy changed in this follow-up. The status-read contention remains a release-readiness item. Carry the two exploratory queue batch commit warnings and the earlier generic alert-evaluation warning into the privacy-safe database investigation. The traces establish a cause for the focused fixture, while the exploratory warnings remain unattributed. [Milestone 6 reliability gate](https://github.com/itguy614/roost/issues/7)

### Typed client

Deterministic socket tests cover malformed and valid starts for polling and subscribe acknowledgements. Latest polling must be empty and at the captured head. Retained and Resume reject skipped-backlog metadata. Recent omission boundaries must be above the prune boundary and below the captured head. The wire cursor stays opaque. Desktop polling and push recovery must retain the applied numeric checkpoint and lineage separately to validate cross-response progression. [IPC contract](ipc-v1.md#ephemeral-log-feed)

Formatting and strict workspace Clippy passed. The focused IPC suite passed all 10 tests. The four-thread workspace run passed 138 tests with one benchmark ignored, including the native contention fixture. The focused A/B evidence above remains the basis for the contention finding.
