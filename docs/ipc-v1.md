# Roost IPC v1

Send one JSON-RPC 2.0 request per UTF-8 line over `roost.sock`, with a newline delimiter. Use named parameters as an object and supply an ID to receive a response. The daemon accepts notifications, which omit the ID and receive no response. This slice supports single requests and sequential pipelining. Batch arrays receive an invalid-request error. A successful `daemon.hello` is required on each connection before other methods. A subsequent unsuccessful handshake clears negotiation.

```json
{"jsonrpc":"2.0","id":1,"method":"daemon.hello","params":{"protocol_version":1}}
```

| Method | Parameters | Result |
| --- | --- | --- |
| `daemon.hello` | `protocol_version` (integer) | `protocol_version` and the available method names in `capabilities` |
| `daemon.status` | Omit or use `{}` | Daemon `pid`, monotonic `uptime_seconds`, `protocol_version`, `startup`, and optional `daemon_instance_id` |
| `project.list` | Omit or use `{}` | Array of project records ordered by canonical path |
| `project.add` | Absolute UTF-8 `path`, optional UUID `idempotency_key` | `operation_id` and `result` containing the created project |
| `project.get` | Project UUID `id` | Project record |
| `project.launchFence` | Project UUID `id` | Daemon instance UUID and project, worker profile, and scheduler profile identity and revision snapshot |
| `mutation.receipt` | UUID `operation_id`, original mutation `method` and `params` object | Original mutation acknowledgement or `null` when no committed record is found |
| `project.remove` | Project UUID `id`, optional `expected_revision`, optional UUID `idempotency_key` | `operation_id` and `result` containing the removed record's `id` |
| `provider.list` | Omit or use `{}` | Supported provider names |
| `provider.detect` | Project UUID `id` | Preferred provider, Herd and system availability, and whether an override is configured |
| `provider.resolvePhp` | Project UUID `id`, optional `provider` or absolute `php` override | Validated executable `path` and `source` |
| `queue.connections` | Project UUID `id` | Latest successful in-memory snapshot for the current project revision, or `null` if absent or invalidated by the watcher |
| `queue.discover` | Same parameters as `provider.resolvePhp` | Fresh snapshot with default connection, connection names and drivers, omission count, observation time, and PHP source |
| `queue.suggestions` | Project UUID `id`, optional `explicit` string array | Incomplete symbolic name suggestions with sources, ordered configured profile queues, and scan coverage flags |
| `scheduler.configure` | Project UUID `id`, optional `options`, optional `expected_revision` for updates, optional UUID `idempotency_key` | Mutation result with the scheduler profile |
| `scheduler.status` | Project UUID `id` | Scheduler profile, saved desired state, and optional observed process state |
| `scheduler.start` | Project UUID `id`, absolute `php` path, optional launch `fence`, optional UUID `idempotency_key` | Mutation result with project `id` and desired state `running` |
| `scheduler.restart` | Same parameters as `scheduler.start` | Queues replacement after cleanup and returns the requested intent |
| `scheduler.stop` | Project UUID `id`, optional UUID `idempotency_key` | Mutation result with project `id` and desired state `stopped` |
| `scheduler.logs` | Project UUID `id` | Bounded, redacted scheduler output lines |
| `scheduler.crashes` | Project UUID `id` | Recent persistent scheduler crash reports |
| `worker.profile.create` | `project_id`, `name`, `connection`, optional `options`, optional UUID `idempotency_key` | Mutation result containing the new profile. Fresh requests require locally owned configuration. |
| `worker.profile.list` | Project UUID `id` | Configured worker profiles |
| `project.update` | Project UUID `id`, `expected_revision`, optional `name`, optional `php` object, optional UUID `idempotency_key` | Mutation result containing the saved project and current worker intent at commit |
| `provider.checkPhp` | Project UUID `id`, `expected_revision`, optional candidate `php` object and optional `include_info` boolean | `runtime` with executable path and source, `version`, `project_revision`, and filtered `info` when requested |
| `worker.project.status` | Project UUID `id` | Worker supervision `phase` and the same observed `slots` as `process.list` |
| `worker.profile.update` | Worker profile UUID `id`, integer `expected_revision`, complete `settings`, optional UUID `idempotency_key` | Mutation result containing the updated profile |
| `worker.profile.edit` | Worker profile UUID `id`, integer `expected_revision`, complete `settings`, boolean `restart`, optional UUID `idempotency_key` | Mutation receipt containing the saved profile |
| `worker.profile.restart` | Project UUID `project_id`, worker profile UUID `id`, integer `expected_revision`, optional UUID `idempotency_key` | Mutation receipt for restarting this profile's supervised workers |
| `worker.profile.scale` | Worker profile UUID `id`, integer `expected_revision`, integer `instances` from 0 to 16, optional UUID `idempotency_key` | Mutation result containing the profile with its saved instance count |
| `worker.profile.setCodeRestart` | Worker profile UUID `id`, integer `expected_revision`, `policy` (`never` or `on_change`), optional UUID `idempotency_key` | Mutation result containing the worker profile |
| `watch.status` | Project UUID `id` | Project `id`, current project `revision`, saved `rules`, `state`, `pending` batch flag, and nullable `problem` |
| `watch.enable` | Project UUID `id`, integer `expected_revision`, optional `rules`, optional UUID `idempotency_key` | Mutation result containing the project with watching enabled |
| `watch.disable` | Project UUID `id`, integer `expected_revision`, optional UUID `idempotency_key` | Mutation result containing the project with watching disabled |
| `project.start` | Project UUID `id`, absolute `php` path, optional Boolean `allow_horizon`, optional launch `fence`, optional UUID `idempotency_key` | Mutation result with project `id` and desired state `running` |
| `project.restart` | Same parameters as `project.start` | Queues replacement after cleanup and returns the requested intent |
| `project.setAutostart` | Project UUID `id`, Boolean `enabled`, optional `expected_revision`, optional UUID `idempotency_key` | Mutation result containing the project record |
| `project.stop` | Project UUID `id`, optional UUID `idempotency_key` | Mutation result with project `id` and desired state `stopped` |
| `process.list` | Project UUID `id` | Slot status including desired and observed state, identity, generation, restart count, backoff, last exit, `reason`, optional `launch_failure`, and recovery block |
| `process.restart` | Project UUID `id`, worker instance UUID `instance_id`, observed `generation`, optional UUID `idempotency_key` | Mutation receipt for restarting one running worker |
| `metrics.process.current` | Project UUID `id` | Project ID and an array of owned running generations with current gauges |
| `metrics.process.history` | `project_id`, optional `profile_id`, `resolution` (`raw` or `5m`), `from` and optional `to` (Unix seconds), optional `limit` and `cursor` | History page with resolution, items, next cursor, more flag, and retention floor |
| `metrics.project.summary` | Project UUID `id` | Desired, running and unresolved counts, gauge coverage, lifecycle totals and profiles |
| `metrics.queue.configure` | Project UUID `id`, Boolean `enabled`, optional UUID `idempotency_key` | Mutation result with project UUID and persisted queue probing opt-in |
| `metrics.queue.current` | Project UUID `id` | Opt-in, polling state with cleanup degradation when applicable, and selector readings with freshness or an unavailable reason |
| `metrics.queue.history` | `project_id`, optional symbolic `connection` and `queue`, `resolution` (`raw` or `5m`), `from`, optional `to` (Unix seconds), optional `limit` and `cursor` | Queue history page with retention floor and next cursor |
| `worker.crash.get`, `scheduler.crash.get` | Crash report UUID `id` | Stored report with `output_state` |
| `event.history` | Optional `project_id`, `limit` from 1 to 256, and `cursor` | Durable sequence-ordered events, `lineage`, `has_more`, `next_cursor`, and `pruned_through` |
| `event.get` | Event UUID `id` and persistent event-history `lineage` | One retained event's approved typed summary and nullable project/profile display names |
| `event.subscribe`, `metrics.subscribe` | Dedicated connection, stream version, scope and starting position | Subscription acknowledgement followed by durable data frames |
| `event.unsubscribe`, `metrics.unsubscribe` | Subscription UUID on the owning connection | Acknowledgement followed by connection closure |
| `metrics.feed.history` | Same metric scope, stream version and position as `metrics.subscribe` | Bounded polling page continuing the same metric feed cursor |
| `notifications.event.policy` | Committed event UUID `id` and event-history `lineage` | `eligible`, `opted_out`, `suppressed`, `unsupported`, or `event_unavailable`, rechecked against the live worker profile |
| `notifications.helper.status` | Omit or use `{}` | Timestamped helper connection, permission and delivery state, last receipt, last terminal submission, last retention or lineage gap, and unknown presentation |
| `metrics.thresholds.get` | Worker `profile_id` | Current profile revision, notification opt-in, and rules |
| `metrics.thresholds.update` | Worker `profile_id`, `expected_revision`, complete `rules` array, optional `notifications` and `idempotency_key` | Mutation result containing the current settings |
| `metrics.alerts.list` | `project_id`, optional `limit` from 1 to 128 and `cursor` | Recent active and closed episodes with evidence, restart accounting, and next cursor |
| `log.tail` | Project UUID `id` | Bounded output lines with instance ID, generation, timestamp, stream, byte count, newline count, and redacted `text` |
| `worker.crashes` | Project UUID `id` | Recent persistent crash reports including exit metadata, reason, and redacted output |
| `group.list` | Omit or use `{}` | Array of group records |
| `group.get` | Group UUID `id` | Group record and member projects with saved worker intent, nullable scheduler intent, and optional `launchable` flags for enabled worker and scheduler configurations |
| `group.create` | `name`, optional `options`, optional UUID `idempotency_key` | Mutation result containing the new group |
| `group.update` | Group UUID `id`, `expected_revision`, `name`, complete `options`, optional UUID `idempotency_key` | Mutation result containing the updated group |
| `group.delete` | Group UUID `id`, `expected_revision`, optional UUID `idempotency_key` | Mutation result containing the deleted group UUID |
| `group.addProject`, `group.removeProject` | Group UUID `id`, `project_id`, group `expected_revision`, optional UUID `idempotency_key` | Mutation result containing the group and its members |
| `group.start`, `group.restart` | Group UUID `id`, group `expected_revision`, `launches` with distinct member `id`, absolute `php` path, optional Boolean `allow_horizon`, optional launch `fence`, optional UUID `idempotency_key` | Mutation result with a per-project outcome |
| `group.stop` | Group UUID `id`, optional group `expected_revision`, optional UUID `idempotency_key` | Mutation result acknowledging per-project stop intent |

Worker profile `options` accepts the following fields and defaults.

| Field | Default |
| --- | --- |
| `queues` | `[]` |
| `instances` | `1` |
| `sleep_seconds` | `3` |
| `tries` | `1` |
| `timeout_seconds` | `60` |
| `graceful_stop_seconds` | `15` |
| `crash_restart` | `"on_failure"` |

Worker mutations use the `operation_id` and `result` envelope. Start, stop, and restart acknowledge intent before the OS transition finishes. A replay returns the historical acknowledgement even across a daemon restart. A replay leaves current intent unchanged. Project reads report saved desired state. A new session resumes saved running intent only when autostart is enabled and the prior lease has confirmed cleanup. A project with active supervision, queued recovery, or unresolved ownership must be stopped before removal. See [worker supervision](supervision.md) for lifecycle and safety details.

Use `worker.project.status` to distinguish saved intent from worker supervision. Its phase is `stopped`, `dormant` (running intent without an active runtime or pending recovery), `active` (including an active project scaled to zero), `replacing`, `recovering`, or `recovery_failed`. A stopped or active project can still have draining or recovery-blocked slots. Read those slot states separately. Older clients may keep using `process.list`.

`process.restart` requires the reported worker instance and generation. The daemon checks current running intent, active supervision, the owned lease, and the saved launch configuration. A stale request returns a conflict. The receipt commits before the daemon requests a graceful replacement. Exact replay recovers the receipt without restarting another generation. Project Stop takes precedence while a replacement is pending.

`worker.profile.restart` uses the saved configuration and current profile revision. It requires an enabled profile with positive capacity and existing worker slots under active supervision. The daemon checks leases and the saved launch settings before committing the receipt. It replaces only that profile's workers and leaves the profile revision, project intent, sibling profiles, and scheduler in place. Exact replay recovers the receipt without requesting a second restart.

`worker.profile.update` requires stopped saved worker intent and confirmed worker cleanup. Profile update, edit, and scale reject file-owned settings and require the current profile revision. The complete update `settings` object contains `name`, `connection`, ordered `queues`, `sleep_seconds`, `tries`, `timeout_seconds`, `graceful_stop_seconds`, `crash_restart`, `code_restart`, `notifications`, and `enabled`. Instance counts change through scale. Scaling to the existing count returns a receipt without advancing the profile revision.

Use `worker.profile.edit` with `restart: false` to save settings while workers run. The daemon leaves currently running processes in place and uses the saved settings for future launches. Edits wait for reserved or claimed worker leases in the edited profile to finish startup so launch settings and supervision policy use the same profile revision. With `restart: true`, the daemon validates active supervision, saved launch settings, owned leases and existing target slots before committing. It commits the profile and receipt together, then requests graceful replacement for this profile only. If the saved profile is disabled, it retires those slots instead. The scheduler, sibling profiles, and project intent stay in place. A lifecycle or ownership conflict leaves the edit unapplied. An accepted receipt records the request, and worker status reports replacement progress. Manual Stop still takes precedence over pending replacements.

For active workers, scaling retains existing desired slots below the new count and gracefully drains surplus slots. Additions use the saved runtime and existing Horizon authorization and must fit daemon capacity. A pending project replacement, unresolved recovery, or an index still draining blocks a conflicting scale. Scaling a stopped project, a disabled profile outside recovery, or a dormant project that opted out of autostart saves configuration without launching workers. If recovery failed and the daemon still records that failure with saved running intent, changing the count returns a conflict. A successful explicit Start restores live scaling. Stop clears the failed recovery and allows saving the count for the next Start. The profile revision and receipt commit together before the daemon applies runtime changes. Poll `process.list` for launch and cleanup outcomes. A replay returns the original result without applying an old scale to a newer runtime.

Scheduler options are `enabled` (defaults to true), `crash_restart` (defaults to `on_failure`), and `graceful_stop_seconds` (defaults to 15, allowed 1–60). Omit `expected_revision` or send `null` to create a scheduler only. A new request with either form returns revision conflict (`-32004`) if the scheduler already exists. This is existing v1 behavior and applies to older CLI clients that omit the revision. To edit an existing scheduler, read its current profile revision with `scheduler.status` and pass it as `expected_revision` (CLI `--revision`). CLI builds without that flag can still create a scheduler and need a revision-capable client for editing. Configuration requires stopped scheduler intent and confirmed cleanup. Local edits to file-owned scheduler settings return a conflict. The scheduler is independently managed from queue workers. See [scheduler lifecycle and demo](scheduler.md).

Watch rules contain `include` and `exclude` arrays of relative globs. Omitting `rules` preserves the saved rules. Watch state is `disabled`, `initializing`, `watching`, or `degraded`. The project watcher and profile policy both default to off. Changing a profile policy requires the project's queue workers to be stopped and their leases cleaned up. File-owned settings and stale revisions return conflicts. See [file watching](file-watching.md).

The optional `watch.status.shared` array lists every configured group directory targeting that project, with `group_id`, the group-relative `path`, `state`, `pending`, and nullable `problem`. The top-level state describes the local watcher. The project's watch opt-in controls both local and shared watching. When the project is opted out, its shared entries have state `disabled` and `pending: false`, even if a directory is watched for other targets. Group options contain optional `root_path`, `watch_rules`, and `shared_paths` entries with a relative directory `path` and explicit `projects` UUIDs. Group lifecycle results contain `id` and a `projects` array. Each entry has a project `id` and a `status` of `accepted` with `workers` and `scheduler` flags, `unchanged`, or `failed` with a structured `error`. Acceptance records intent. Poll the usual worker and scheduler status methods for observed state. Group start and restart can carry the `project.launchFence` snapshot on each prepared member launch. Each `group.get` member may include `launchable: {"workers": true, "scheduler": false}`. The worker flag requires at least one enabled worker profile with a positive saved instance count. The scheduler flag requires an enabled scheduler profile independently. The flags describe configuration. Process state, spare global capacity, and confirmed cleanup are reported separately. Clients should treat absent flags as unknown. The daemon validates each supplied fence within the group mutation transaction. A stale fence fails that member before it changes intent. Other members retain the existing partial-outcome behavior. Pass the group revision to `group.stop` when stopping the membership you reviewed. A stale revision rejects the entire stop before changing any intent. Omitting it retains the existing v1 behavior of stopping current membership. Older daemons may reject the new fields as invalid parameters. Clients that require these guards should report that error and leave the action unapplied.

The `startup` field is `first_start`, `after_clean_shutdown`, or `after_interrupted_shutdown`. Worker exits can also include a `stop_cause` such as `project_stop`, `project_restart`, `daemon_shutdown`, or `daemon_disconnected`. Startup failure classifications include `validation`, `spawn_rejected`, `resource_unavailable`, `readiness_timeout`, `state_publication`, and `cancelled`. The response fields and methods are additive to IPC v1.

`daemon_instance_id` is an optional UUID identifying this daemon process instance. Older v1 daemons omit it; clients must treat absence as unsupported identity evidence rather than inventing an ID. The disposable Milestone 6 controller uses it with the daemon PID, persisted owner record, native process start identity, executable identity, launchd job and singleton lock when confirming a session start. It does not alter ordinary lifecycle requests or process state.

Queue current polls at ten seconds. New raw queue history items have a `coverage` object with `periodic`, `legacy`, `initial`, `availability_changed`, `reason_changed`, and `identity_changed` booleans. Five-minute queue history reports `pending.periodic_observations`, `transition_observations`, and `legacy_observations` alongside `observations`, `samples`, and `expected_samples`. A raw item can be both periodic and a transition. The new rollups aggregate successful periodic readings only and expect up to ten slots. Previously finalized ten-second rollups use a null `periodic_observations` field and keep their original statistics. See [queue history](queue-metrics.md#opt-in-current-readings-and-history) for gaps and retention cursors.

UUIDs are strings. Path and registration validation runs in the daemon. The CLI resolves relative paths against its own working directory before sending them. `project.add` verifies a regular file at `artisan` after resolving the project directory. It does not execute PHP.

Configuration mutations commit before the response. Worker lifecycle mutations acknowledge acceptance before the process reaches the requested state. With an idempotency key, the daemon uses it as the operation ID and can replay a committed success after a lost response or restart. Retry with the same method and arguments. Reusing a committed key for different arguments or a different method returns a conflict. Without a key, the server generates a fresh operation ID. Clients can instead use the additive read-only `mutation.receipt` capability. Pass the original method and serialized arguments, including the matching `idempotency_key` in `params`. A committed key with a different method or arguments returns a conflict. Receipt lookup is read-only. A `null` result means no matching receipt was visible at lookup time. An earlier submission can still complete. After an uncertain outcome, refresh the affected project and inspect the daemon’s current configuration, desired intent, and observed lifecycle as applicable before deciding whether to issue another deliberate mutation. A missing receipt alone never authorizes resubmission.

Pass the unchanged `project.launchFence` response on a prepared worker or scheduler launch. The mutation transaction compares the daemon instance UUID, project revision, sorted worker profile IDs and revisions, and optional scheduler profile ID and revision before accepting fresh intent. A daemon restart or persisted configuration revision change invalidates an unaccepted prepared request. Receipt lookup still works for a committed request in the same database after either change. Existing callers can omit the fence. The optional `expected_revision` on autostart and removal adds a compare-and-set check inside the mutation transaction. Autostart is a daemon-local recovery preference. Removal still enforces group membership and guardian cleanup and unregisters the project without deleting Laravel files.

| Code | Meaning |
| --- | --- |
| `-32700` | Invalid JSON or incomplete newline-delimited frame |
| `-32600` | Invalid request envelope |
| `-32601` | Unknown method |
| `-32602` | Invalid parameters or project validation failure |
| `-32603` | Internal failure or database busy |
| `-32000` | Handshake required |
| `-32001` | Unsupported protocol version, with `error.data.supported` |
| `-32002` | Request or response exceeds its size limit |
| `-32003` | Project, profile, or group not found; for `event.get`, generic event unavailable |
| `-32004` | Already registered, mutation identity or revision conflict, or a worker safety constraint |
| `-32005` | PHP provider or discovery unavailable, or the probe failed or returned invalid data |
| `-32006` | Probe timed out |
| `-32007` | Probe output exceeded its limit |
| `-32008` | All discovery slots are busy |
| `-32020` | History cursor invalid, expired, or bound to another query or database lineage; `event.get` lineage mismatch |

`event.get` requires both the event UUID and the persistent event-history lineage returned by `event.history`. The daemon performs an indexed exact-ID lookup and reads the lineage and nullable display metadata in one read transaction. A valid UUID not retained in the supplied lineage returns `-32003` with `error.data.kind: "event_unavailable"`; a different lineage returns `-32020` with `error.data.kind: "lineage_changed"`. Invalid parameters use `-32602`. The method is independently capability-negotiated, so clients must check for `event.get` before calling it; older v1 clients and methods are unchanged.

The response is a privacy-limited projection: event UUID, decimal sequence string, project/profile UUIDs, worker or scheduler kind, slot, event kind, Unix timestamp, nullable crash UUID, and nullable project/profile names. It omits stored event JSON, notification policy flags, project paths, queue names, environment values, process arguments, credentials, and crash/log output. Project/profile deletion does not remove the retained event and yields null display names. The read does not change event history, process lifecycle, alert acknowledgement, or notification delivery. CLI equivalent: `roost event get ID --lineage VALUE`.

For expired `event.history` cursors, `error.data` includes `pruned_through`, `recovery_cursor`, and `earliest_retained`. The latter is the first global retained sequence as a string and its original Unix timestamp `at`. Use the same filter with `recovery_cursor`.

The endpoint uses a user-owned state directory with mode `0700`, a socket with mode `0600`, peer UID validation, and an exclusive lock for the daemon. The server accepts up to 32 active connections. Requests are capped at 64 KiB and responses at 4 MiB, excluding delimiters. Reads and writes have five-second deadlines. The server closes idle connections and connections that send an oversized request.

See [Laravel runtime and queue discovery](laravel-discovery.md) for selection precedence, limits, and the bootstrap trust boundary.

### Saved project and PHP settings

Both new methods are advertised by the v1 handshake. A `php` object contains `provider` (`herd` or `system`) and `php_override` (an absolute executable path or null). The object replaces both saved PHP fields together. Omitting the object leaves both unchanged on update and checks the saved selection on a read. A saved executable takes precedence over the saved provider. The registered root is read-only through this method.

An update compares the current project revision and requires local configuration ownership. A display name can change during worker or scheduler activity. Changing either saved PHP field requires stopped durable intent for workers and the scheduler, no pending replacement or recovery, and confirmed cleanup. An accepted change preserves both intents, does not start or stop services, clears the project's queue discovery and queue metrics PHP caches, and advances the revision. Existing launch fences reject the older revision. Legacy unguarded v1 launch clients retain the existing explicit executable contract. A no-op retains the revision. A supplied mutation UUID records the resulting configuration in the same transaction and permits read-only lookup through `mutation.receipt` using the original method and exact payload. A missing receipt requires reconciliation against current observations.

The save validates structure without launching PHP. An unavailable Herd installation or missing but structurally valid executable may be saved so settings can be repaired or staged before PHP is installed. Check PHP is an explicit bounded read of the saved selection or a draft. It checks the project revision before and after resolution and checks executable responsiveness and version with `-n`, which bypasses normal PHP configuration. Laravel readiness is outside the check. No runtime check result is committed. The result identifies the executable resolved by that particular check. Supervised process identity and runtime in use are separate. A configured absolute path is executable input and should identify a trusted PHP binary.

With `include_info: true`, the daemon invokes the resolved executable with `-i` under normal CLI configuration instead of the simple version probe. The process uses the bounded probe runner and its minimal environment. Standard output and error share a 128 KiB capture limit. The daemon returns a fixed set of CLI configuration fields with validated values, such as the loaded configuration file and memory limit. It omits environment and request variables, arbitrary extension settings and raw output. This projection assumes a trusted PHP executable.

For check failures, recognized `error.data.reason` values include `project_unavailable`, `executable_unavailable`, `herd_unavailable`, `herd_resolution_failed`, `system_unavailable`, `timed_out`, `output_limit`, and `version_unavailable`. Queue discovery's existing error contract is unchanged.

See [process metrics](process-metrics.md) for gauge states, cursor recovery, and the raw-to-rollup cutover.

See [queue depth metrics](queue-metrics.md) for adapter semantics and cursor recovery.

The helper status `delivery` field is independent of the IPC connection and OS permission. It is `operational` while the loop can process events, `waiting_for_authorization` while an eligible pending event is held for undetermined or unknown OS permission, and `journal_uncertain` if delivery is paused until an operator restarts the helper after an ambiguous journal replacement. A missing, stale, or older heartbeat reports `delivery: "unknown"`.

See [native notifications](native-notifications.md) for the local journal, permission and OS delivery semantics.

### Portable project configuration

The daemon advertises `config.get`, `config.validate`, `config.apply`, `config.detach` and `config.export` as additive capabilities. See the [v1 manifest and ownership contract](portable-config-proposal.md) for the file schema and precedence.

| Method | Parameters | Result |
| --- | --- | --- |
| `config.get` | `id` | `effective` saved project, worker and scheduler configuration and attachment, plus `source` status |
| `config.validate` | `{"kind":"project","id":"…"}` or `{"kind":"root","path":"/absolute/app"}` | Root, source status, normalized manifest when valid, effective settings for a registered project, worker effects, optional review and blockers |
| `config.apply` | `id`, exact `review` returned by validation, UUID `idempotency_key` | Mutation receipt with `outcome` and effective settings |
| `config.detach` | `id`, `configuration_hash` from `config.get.effective`, UUID `idempotency_key` | Mutation receipt with `detached` outcome and effective settings |
| `config.export` | `id` | Effective portable v1 manifest without local settings or retired profiles |

An attachment holds the last applied source hash, worker UUID-to-key bindings and retirement flags. Source momentarily unreadable or missing leaves the attachment and effective configuration intact. Preview by root has no mutation review. The source read uses the existing bounded discovery capacity and leaves filesystem work outside the supervisor lock. It executes no PHP. A fresh apply compares the exact source hash, daemon instance and reviewed configuration fence. Apply removes no project file, creates no service intent and never sends a process signal. The runtime uses the last committed settings. Formatting-only acknowledgement updates the source hash and leaves configuration revisions unchanged.

Substantive writes go through the same SQLite transaction as the receipt. `mutation.receipt` looks up the original operation without rereading the source file. Fresh requests fail with stable `error.data.reason` values including `source_changed`, `source_unavailable`, `configuration_changed`, `stale_daemon`, `workers_running_intent`, `scheduler_running_intent`, `worker_cleanup_pending` and `scheduler_cleanup_pending`. Reopen the review after a conflict. A missing receipt remains inconclusive.

### Guided project setup

A daemon with onboarding support advertises these additive IPC v1 methods. Existing registration and registered-project discovery payloads are unchanged. [Approved contract and interaction design](guided-onboarding-proposal.md)

| Method | Request | Result |
| --- | --- | --- |
| `project.setup.inspect` | `path` | Canonical `root: {path, identity}`, folder-derived name, preferred and supported providers, duplicate registration ID and blockers, portable `source`, and parsed `portable` manifest if valid. |
| `project.setup.discover` | `root`, `provider`, `allow_bootstrap: true` | Resolved runtime, PHP/Laravel versions, bounded connection snapshot, `default_queue`, optional `recommended_connection`, incomplete static `suggestions`, Horizon metadata state and optional sanitized failure reason. Unavailable fields are null. Detected Horizon suppresses `recommended_connection` while preserving discovered queue settings. |
| `project.setup.review` | `root`, `source`, and `settings` | Normalized manifest-shaped `effective` preview, typed `warnings`, and `reviewed: {draft, fence}`. Validation blockers are structured RPC errors. The source observation is `missing`, `invalid`, or `valid` with the exact file hash. Settings are tagged by `owner` with `portable` or `local`. |
| `project.setup.finish` | Exact `reviewed` object and UUID `idempotency_key` | Mutation receipt with the saved configuration snapshot, including project, worker and scheduler UUIDs. |

Local settings carry the display `name`, PHP `provider`, optional worker, and `scheduler` and `watching` booleans. The worker uses the v1 worker fields. Its portable key is normalized to `default` for preview and remains local after save. An empty `queues` array means the connection default. Local autostart and notifications begin off. Portable settings come from the exact reviewed manifest. Desired states begin stopped and Finish does not launch processes.

Inspect, discover and review make no configuration writes. Discovery requires explicit consent because it bootstraps Laravel. It uses shared probe capacity, passes a bounded sanitized projection, and leaves the registered-project discovery cache untouched. Changed canonical roots, source observations, settings, duplicate registrations or daemon instance invalidate a fresh Finish request. Inside the write transaction, Finish makes a final bounded read for both portable attachment and deliberate local setup. It checks the observed source classification and the exact byte digest of any valid source. A filesystem edit after that read leaves the reviewed snapshot in SQLite. A committed receipt can be recovered across daemon restart using `mutation.receipt` with the exact original request. Receipt absence is inconclusive. See [CLI setup walkthrough](guided-onboarding-proposal.md#cli-verification) for a reproducible registration.


### Durable event and metric feeds

Negotiate `daemon.hello` on a fresh socket and check capabilities before opening a feed. Use `event.subscribe` or `metrics.subscribe` with an ID and the matching `event.unsubscribe` or `metrics.unsubscribe` capability. Subscription and feed-poll IDs are strings or numbers of at most 128 encoded bytes. A subscription owns its socket until unsubscribe or closure. Keep ordinary requests on a separate negotiated connection.

A subscribe request has `stream_version: 1`, a `scope`, and an explicit `position`. The position is `{"kind":"latest"}`, `{"kind":"retained"}`, or `{"kind":"resume","cursor":"<opaque>"}`. Latest deliberately skips existing backlog. Retained starts after the current committed prune boundary. Resume never silently substitutes either starting position.

- Event scope is `{}` for all events or `{"project_id":"<uuid>"}` for one registered project.
- Process scope is `{"kind":"process","project_id":"<uuid>","resolution":"raw"}`, with optional `profile_id`.
- Queue scope is `{"kind":"queue","project_id":"<uuid>","resolution":"raw"}`, with optional symbolic `connection` and `queue` filters. An omitted or null filter matches all values. Both metric families support `"raw"` and `"5m"` with independent sequences. Rollups contain committed, finalized buckets.

```json
{"jsonrpc":"2.0","id":2,"method":"event.subscribe","params":{"stream_version":1,"scope":{},"position":{"kind":"latest"}}}
{"jsonrpc":"2.0","id":2,"result":{"stream_version":1,"subscription_id":"<uuid>","lineage":"<database lineage>","replay_through":"347","pruned_through":"0","next_cursor":"<opaque>","checkpoint_through":"347"}}
{"jsonrpc":"2.0","method":"event.update","params":{"subscription_id":"<uuid>","message":{"kind":"data","phase":"live","items":[],"next_cursor":"<opaque>","checkpoint_through":"347"}}}
{"jsonrpc":"2.0","id":3,"method":"event.unsubscribe","params":{"subscription_id":"<uuid>"}}
{"jsonrpc":"2.0","id":3,"result":{"subscription_id":"<uuid>"}}
```

Data updates use `event.update` or `metrics.update`. Each message contains the subscription UUID, `kind: "data"`, phase `replay` or `live`, existing event or metric history rows in sequence order, and the next opaque cursor. The ACK, each data frame and each polling page expose the decimal `checkpoint_through` so clients can report a skipped interval without parsing a cursor. Sequence numbers and watermarks are decimal strings. The ACK pins a committed replay head. A live checkpoint marks handoff after replay, including when replay is empty. The daemon checks the head again immediately, so commits during replay are eligible for live delivery. Reads only follow durable records. Raw and rollup scope, project filters, and database lineage are part of cursor identity. Timestamps may move backward without moving a cursor backward. Metric feed expiration is based on committed retention pruning.

Apply all rows in a frame before saving its cursor. Empty matching scans advance across the scanned sequence interval. A frame limited by item count or bytes advances only through the last row delivered. If the first matching record cannot fit, the daemon reports `record_too_large` and keeps the previous checkpoint. Syntax and transport errors likewise leave recovery to the last fully applied cursor. A reconnect after partial consumption can redeliver rows. Dedupe by lineage, feed scope, and sequence. Events also carry stable IDs for presentation.

Feed exhaustion or invalidation may be sent as `{"kind":"terminal","error":{"code":-32022,"message":"feed could not continue","data":{"kind":"catch_up_required"}}}` within the update envelope, followed by closure. Cursor errors use `-32020`. `cursor_expired` supplies `pruned_through` and an explicit `recovery_cursor`. Events also include the earliest retained event sequence and timestamp, when present. Report the gap before continuing. Equality with `pruned_through` is valid. `cursor_lineage_changed` requires clearing rows and the cursor for the affected feed before choosing a new starting position. Invalid cursors, wrong scopes and in-progress legacy event cursors are separately identified. An unsupported stream version, exhausted admission or reader capacity, and an oversized record are `-32022` with a machine-readable `data.kind`.

Use `event.history` with the last delivered event cursor when push is unavailable. A polling cursor pinned to an unfinished page scan must be drained before using it in a subscribe request. Use the additive `metrics.feed.history` on ordinary IPC for the equivalent metric fallback. It takes the same metric scope and position and returns `{items,next_cursor,checkpoint_through,has_more,lineage,pruned_through}`. Follow `has_more` using the returned cursor, including on empty pages. Starting with Latest yields a head checkpoint with an empty page. Existing range-pinned metric history cursors remain separate. If a daemon lacks the feed fallback, an ordinary current snapshot or a separately requested chart range can still be read without establishing feed continuity.

The Rust subscription client validates decimal sequence positions, watermark order, and record order within each frame. The empty live handoff frame marks the replay watermark. Later data frames advance the transport checkpoint even when their scope matches no records. Checkpoints received over IPC and cursors saved after applying records are separate. A timed-out, failed or cancelled read closes the dedicated transport. Resume on a fresh connection with the last applied cursor.

#### Limits and cancellation

The daemon admits four dedicated sessions within its existing 32-client limit and four concurrent blocking feed reads shared with the polling fallback. Each read checks at most 1,024 sequence positions and fetches at most 65 matching rows. A frame carries at most 64 records and 64 KiB of JSON before the newline. Initial replay and each contiguous live catch-up burst are bounded to eight data frames. The daemon yields between frames and terminates with `catch_up_required` if there is more work after that burst. Resume the last applied checkpoint or use bounded fallback polling. A client should back off on `reader_busy` or `subscription_limit`. An operator-led restore from an older copy should discard saved feed checkpoints because the copy can preserve its original lineage.

The daemon holds one pending frame and applies a five-second write deadline. Unsubscribe completes any frame already being written or closes the connection on deadline. After a successful unsubscribe ACK there are no updates and the socket closes. EOF, malformed controls and daemon shutdown also release the session slot. A cancelled SQLite read keeps its read slot until the bounded query exits. A client can always close its connection. Heartbeats have `{"kind":"heartbeat"}` and do not advance the cursor. An idle feed sends them every 15 seconds. Clients should close and reconnect after 45 seconds without a complete frame.

Post-commit wake signals coalesce without carrying records. A five-second reconciliation read covers missed signals only for active feeds. Zero subscribers cause no background subscription reads. Feed work does not change sampling or PHP probe cadence. For development, set `ROOST_FEED_DIAGNOSTICS=1` to log aggregate per-session scan and frame counts and transport closure kinds, without payloads or cursor contents.


### Ephemeral log feed

Negotiate v1 and check `log.subscribe`, `log.unsubscribe` and `log.read` independently. The dedicated subscription uses the same ACK, replay/live, heartbeat and terminal envelopes as other feeds. Its update method is `log.update`. The scope is `{"project_id":"<uuid>","source":"workers"}`. Use `"scheduler"` for scheduler output. A cursor binds both scope fields and the boot-unique log lineage. A new worker generation keeps the journal continuous. A daemon restart creates a new log lineage even when it uses the same SQLite database.

```json
{"jsonrpc":"2.0","id":2,"method":"log.subscribe","params":{"stream_version":1,"scope":{"project_id":"<uuid>","source":"workers"},"position":{"kind":"recent"}}}
```

- `retained` starts after the current global prune boundary. `latest` goes directly to the head. `recent` selects a scoped suffix of at most 128 records and 64 KiB, charged as UTF-8 text plus fixed record metadata. The starting position, suffix and replay watermark are selected under the same journal lock. If a scoped row was deliberately skipped, `skipped_through` reports the starting checkpoint. This is a sequence boundary, so its interval can include other scopes. A nonzero `pruned_through` identifies earlier global eviction independently of recent-start omissions. `resume` uses only the supplied cursor.
- `log.read` uses the same request parameters on an ordinary connection and returns one page. It exposes `items`, `next_cursor`, `lineage`, `checkpoint_through`, `pruned_through`, `replay_through`, `has_more` and an optional `skipped_through`. The watermark is pinned per request. A `latest` page is empty and its checkpoint equals that watermark. `latest` may report that it intentionally omitted retained output through the head. `recent` may report an earlier omission boundary. `retained` and `resume` never include intentional omission metadata, including in subscribe acknowledgements.
- Each record has a decimal `sequence`, `project_id`, `source`, `profile_id`, `slot`, `instance_id`, `generation`, `stream` and epoch `at`. `kind: "output"` carries the existing `bytes`, `newlines` and sanitized `text`. `kind: "capture_gap"` reports `reason: "ingress_limit"` and an exact positive `omitted` summary count, or `"pipe_read_interrupted"` / `"exit_drain_interrupted"` with `omitted: null`. Gaps never stand in for lifecycle events. Capture order is daemon drain order across pipes and slots. Wall-clock timestamps can repeat or move backward.
- `cursor_expired` identifies the inclusive global interval `missing_from` through `pruned_through`, `scope_uncertain: true` and an explicit `recovery_cursor`. Output for the requested scope may or may not have been in that interval. A checkpoint equal to the prune boundary remains valid. `cursor_lineage_changed` identifies the new lineage and its retained recovery cursor. Treat the two lineages as separate transcripts. Intentional starts, capture gaps and retention uncertainty are distinct from evicting rows from a local display buffer.

Pass the returned cursor in a new `resume` request to continue, including when transitioning between polling and push. Desktop recovery must retain the applied numeric checkpoint and lineage alongside the opaque cursor. For a resumed polling page, verify the lineage matches, the applied checkpoint is at or beyond the prune boundary, every row advances beyond the applied position, and the page checkpoint does not regress. Require progress while `has_more` is true. An unchanged checkpoint is valid for an empty page at the head. A resumed subscribe acknowledgement must match the applied lineage and checkpoint before accepting replay. The typed client validates each response's shape and requested start. It cannot infer the caller's applied position from an opaque cursor. Save the new cursor, checkpoint and lineage together after applying the records or accepting the verified empty interval.

Log frames carry at most 32 records and 32 KiB. One log session shares the four dedicated feed slots and the four blocking feed-read permits with existing feeds and read fallbacks. Up to eight frames can be sent per replay or live catch-up turn. A filtered scan checks at most 1,024 sequence positions and copies at most 33 matches. A shortened frame stops at its last delivered record. Unread matching records remain resumable. Use the last applied cursor after catch-up termination or connection loss. A valid unsubscribe ACK ends the stream. A partially read, cancelled or invalid typed transport closes and cannot be reused.

The in-memory journal retains at most 4,096 entries and 2 MiB of summary text across all projects. Each pipe contributes at most two summaries per supervision pass, plus bounded markers. The rule applies even with no subscriber, so a zero-subscriber daemon still budgets capture, but performs no background log feed reads. Legacy `log.tail`, `scheduler.logs` and persisted crash output keep their original response shapes and output budgets. All output still passes through the existing best-effort sanitizer. Arbitrary application output can contain sensitive information the sanitizer does not recognize.

To inspect a bounded excerpt, run `roost log read workers PROJECT_ID` or `roost log read scheduler PROJECT_ID`. Pass the returned `next_cursor` as the last argument to continue.
