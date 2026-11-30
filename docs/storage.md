# Storage and domain schema

The daemon owns `roost.sqlite3` in its private state directory. The CLI uses IPC for all operations. SQLite migrations run transactionally at daemon startup and record their version in `PRAGMA user_version`. The daemon refuses an unknown schema version. Migration 001 creates groups, projects, worker profiles, and mutation receipts. Migration 002 adds worker leases with unique profile and slot identity. Migration 003 adds project intent, the daemon shutdown marker, and bounded worker crash history. Migration 004 adds scheduler profiles, intent, leases, and crash reports. Scheduler profiles and open leases are unique per project. The migration preserves existing worker leases and mutation receipts. Legacy projects start with stopped intent and retain their profiles and any unresolved leases. Foreign keys prevent deleting a project or profile while its worker leases remain. Indexed identity and relationship fields live in SQLite columns alongside the serialized record. Foreign keys are enabled for every connection.

## Records

Each record has a UUID `id` and integer `revision`. Revisions start at 1. Repository updates compare the supplied revision and increment it on success. Deleting a project cascades to its worker profiles. Group deletion requires the group to contain no projects.

- **Project** includes optional `group_id`, `name`, canonical `path`, `provider` (`herd` or `system`), optional absolute `php_override`, `desired_state` (`stopped` or `running`), `autostart`, `watch_enabled`, `watch_rules`, and `config_owner` (`local` or `file`). Registration saves a unique canonical path, Herd as the configured provider, desired state stopped, local ownership, and disabled autostart and watching.
- **Group** includes `name`, optional canonical `root_path`, `watch_rules`, optional `shared_paths`, and `created_at` and `updated_at` in Unix seconds. Each shared path pairs a relative directory with explicit project UUIDs. Existing group records decode with an empty mapping list. Membership uses the project's existing optional foreign key and advances the group revision.
- **Worker profile** includes `project_id`, `name`, `connection`, ordered `queues`, `desired_instances`, `sleep_seconds`, `tries`, `timeout_seconds`, `graceful_stop_seconds`, `crash_restart` (`never`, `on_failure`, or `always`), `code_restart` (`never` or `on_change`), `notifications`, and `enabled`. An empty queue list leaves the connection default to the future runner.
- **Scheduler profile** includes a UUID, unique `project_id`, `enabled`, `mode` (`schedule_work`), `crash_restart`, `graceful_stop_seconds`, and `revision`. Scheduler intent and crash history are stored separately from worker data.
- **Watch rules** are an object with `include` and `exclude` arrays of strings.

The domain validates names, paths and worker settings. The daemon registers projects and manages groups through IPC. Worker profiles can also be created and listed through IPC. Project intent is stored separately from configuration revision. The daemon presents saved desired state in project reads. Live observations remain in memory, while completed unexpected exits can produce a bounded SQLite crash report.

For successful keyed mutations, the daemon stores the serialized request identity and original result in the same SQLite transaction as the change. Receipts currently remain in the local database indefinitely.

Migration 005 adds process-generation series, raw observations, five-minute rollups, cursor lineage and pruning watermarks, and per-slot lifecycle totals. It preserves configuration and existing leases. It seeds one confirmed launch for each worker or scheduler lease already recorded as running. Subsequent launch counts advance with each running lease transition. Crash counts advance with the same transaction that records the diagnostic and releases the lease. Each maintenance pass finalizes at most one populated bucket and prunes up to 512 raw rows and 256 rollups in one transaction. Raw pruning waits for a committed rollup. See [process metrics](process-metrics.md) for query boundaries and storage measurements.

Migration 006 stores per-project queue polling opt-in, queue series, raw samples, finalized rollups, and a separate history lineage and pruning watermarks. Existing projects start disabled. Queue readings and retention are written independently of the worker and scheduler supervision lock. Project deletion cascades to its queue metrics. See [queue depth metrics](queue-metrics.md).

Migration 007 adds queue history observation flags, a per-series 30-second slot, transition checkpoints per opted-in selector, and rollup coverage counters. Opt-out deletes the checkpoints. Retention removes unused checkpoints when the corresponding history series ages out. The migration preserves the existing queue history cursor lineage and flags older observations as legacy. Raw retention stays at 24 hours and five-minute rollups stay at seven days.

Migration 008 adds an independent event sequence and retention watermark, revisioned profile rules, alert episodes, and durable cooldown and restart-attempt accounting. It preserves earlier crash reports and telemetry and does not synthesize events for crashes from earlier schema versions. See [alerts and events](alerts-and-events.md).

Migration 009 adds the verified elapsed clock checkpoint for alert cooldown and restart eligibility. It conservatively re-anchors legacy window rows and preserves charged attempts, episodes, events, and process ownership.

## Portable configuration

Migration 010 adds `portable_attachments`. Each row belongs to one installed project and records the last explicitly applied source hash, the manifest keys bound to profile UUIDs, and retirement metadata. Projects and service profiles retain their existing tables and revisions. Reviewed application updates configuration, provenance and its idempotency receipt together. On detach the source hash is cleared and retained profile identities and retirement flags stay in SQLite. No mutation writes back to the source file.
