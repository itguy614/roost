# Milestone 5.2 portable project configuration proposal

Status: owner-approved contract. The first implementation slice covers the daemon and CLI. The [Milestone 5 roadmap](milestone-5-plan.md), [engineering specification](../SPEC.md), and [IPC v1 contract](ipc-v1.md) govern implementation.

## Recommended model

Use one opt-in `.roost.json` in the registered Laravel app root, alongside `artisan`. The daemon validates it, shows the exact changes, and applies the reviewed snapshot to SQLite. SQLite remains the source for launch configuration and process custody. Ordinary registration, daemon startup, edits to the file, and watcher events leave the last applied snapshot effective. A missing, invalid, or changed file has an explicit source status. Owners can fix the file and apply again or explicitly detach. Roost leaves the source file on disk in either case.

This makes a checked-out configuration shareable without turning a branch switch, editor save, daemon restart, or temporary missing file into a lifecycle action or ownership change. It also gives CLI and desktop users the same review and recovery path.

## File schema v1

One UTF-8 JSON object, at most 32 KiB. The daemon rejects duplicate object members, unknown fields at every level, unsupported schema versions, malformed JSON, and excess records. A versioned file is a complete description of its **file-owned** fields. Omitted optional fields take the v1 defaults on every apply. They do not inherit a prior snapshot.

```json
{
  "version": 1,
  "name": "Dispatch",
  "php": { "provider": "herd" },
  "workers": [
    {
      "key": "dispatch-default",
      "name": "Default",
      "connection": "database",
      "queues": [],
      "instances": 1,
      "code_restart": "on_change"
    }
  ],
  "scheduler": { "enabled": true },
  "watch": {
    "enabled": true,
    "include": ["app/**/*.php", "routes/**/*.php", ".env", "config/**/*.php"],
    "exclude": []
  }
}
```

| Field | Type and v1 semantics |
| --- | --- |
| `version`, `name` | Required integer `1` and validated project display name. |
| `php` | Optional object. `provider` is `herd` or `system` and defaults to `herd`. |
| `workers` | Optional array, default empty. At most 32 declared profiles, with distinct keys and distinct display names. `key` is stable within the project, matches `[a-z0-9][a-z0-9_-]{0,63}`, and survives display-name edits. `name` and `connection` are required. `queues` is ordered and defaults to empty, meaning the selected connection's default queue. |
| Worker options | `enabled` defaults true. Unsigned integer `instances`, `sleep_seconds`, `tries`, `timeout_seconds`, and `graceful_stop_seconds` default to 1, 3, 1, 60, and 15, respectively. Instances are 0–16 and grace is 1–60 seconds. `crash_restart` is `never`, `on_failure`, or `always`, default `on_failure`. `code_restart` is `never` or `on_change`, default `never`. |
| `scheduler` | Optional object or null. Missing or null means no enabled portable scheduler. An object has optional `enabled` (true), `crash_restart` (`on_failure`) and `graceful_stop_seconds` (15, range 1–60). Mode is `schedule_work` in v1. |
| `watch` | Optional object. `enabled` defaults false and `include` and `exclude` default to empty arrays. Empty includes select Roost's standard include rules. Standard exclusions still apply. Use the existing glob validator and its limits. |

Use the same domain and argv validation as existing interactive settings. Reject a manifest that could exceed the daemon's 32-process limit with this project's enabled worker slots and enabled scheduler alone. Start still checks current shared capacity. Connection and queue names use Roost’s discovery-safe symbolic identifiers. A legacy setting that resembles a URL or token is rejected on export rather than copied into a shareable file. A configured connection is a symbolic Laravel connection name. Validation checks its shape without probing Laravel or claiming the connection is usable.

The filename and location are fixed. Watch globs are relative to the file's directory, which is the app root. Reject absolute or escaping patterns using the existing watcher rules. The document has no project-root setter, include directive, arbitrary command, executable path, secret field, daemon UUID, or database row ID. Machine-specific absolute PHP paths stay local. The daemon opens the exact file against the verified app directory, refuses symlinks and non-regular files, and stops reading at the size limit. Validation reports an error code and field location without echoing file contents. Hand-authored files should contain symbolic names and portable settings.

## Ownership, precedence and profile identity

- **File-owned on attach:** display name, preferred provider, worker definitions and capacity, scheduler configuration, and project watch rules and enablement. Edit the file and apply a new preview. Existing write APIs must reject changed file-owned fields even when the source is missing or invalid.
- **Local settings:** registered identity and root, group membership and shared watch targets, daemon autostart, an optional trusted local PHP executable, and profile notification opt-in and alert settings. Local settings are excluded from the manifest and export. Preserve them across apply, initialize new profile opt-ins to off, and identify retained overrides in preview. Audit current project-wide ownership gates so narrow local-field operations retain their revision and lifecycle checks. In particular, a local PHP edit must keep the file-owned provider and name and still pass both service cleanup checks. General profile edits remain file-owned.
- **Launch precedence:** explicit one-shot executable, explicit one-shot provider, saved local executable, then the effective preferred provider. A retained local executable can shadow a provider change in the file. Preview makes that visible. Saving a different provider or clearing a local override never runs PHP.
- **Stable profile IDs:** bind each portable key to a SQLite profile UUID within the registration. On first attach, an exact unique display-name match may adopt an existing profile UUID. Show every adoption in preview and block ambiguous matches with instructions to rename the local profiles before linking. For later applies, the key is authoritative. A new key gets a new UUID. Renaming the key therefore previews a retirement and an addition.
- **Retirement:** preview and explicitly apply retirement of omitted keys and unmatched local profiles on first attach. Disable and retain their records and existing local policy and history. The same key in a later apply reuses its UUID and restores the reviewed file settings. Existing scheduler removal similarly disables its row when present. This avoids deleting alert rules, cooldowns and restart-attempt accounting through cascade deletes. Exclude retired definitions from export. Keep them visibly labeled wherever surfaced. Cap records managed by this reconciliation at 128 profiles and 2 MiB of saved profile data per project, including retired records. At that boundary, reuse keys or reduce the proposed additions. Never prune a profile as a side effect of apply.
- **Detach:** deliberately switch ownership back to local using the current applied settings and existing IDs. Keep retired services disabled and preserve local settings. Require the same safe lifecycle state as an attach. A later attach is a fresh reviewed action. Explicitly re-enabling a detached service through local settings clears its retirement marker.

## Review, apply and recovery

| Operation | Proposed contract |
| --- | --- |
| `config.get` | For a project ID, show effective settings, ownership, last applied source hash and the result of a bounded source inspection. Recognize missing, invalid, unchanged and changed sources. Effective settings remain readable even when the file cannot be read. |
| `config.validate` | For a registered ID, read the source and return a typed preview of field changes, adoption, additions, retirements, local settings kept, and current blockers. A candidate app root is supported as a read-only preview for future onboarding. Report a duplicate registration explicitly. Validation neither writes durable state nor runs PHP. |
| `config.apply` | For a registered ID, require the full reviewed fence and a mutation UUID. A review fence binds canonical root identity, daemon instance, project revision, worker IDs and revisions, scheduler ID and revision when configured, a SHA-256 of the exact file bytes and the normalized change plan. New profiles are described by key in preview and assigned UUIDs on commit. Apply rebuilds the plan from a bounded read of the conventional path and checks it against current configuration in the write transaction. |
| `config.detach` | For an attached project, require the reviewed project and configuration revisions and a mutation UUID. It operates on the applied snapshot so a missing file cannot trap the project in file ownership. |
| `config.export` | Return deterministic v1 JSON for non-retired effective portable settings, including disabled definitions. Reuse existing portable keys and derive local keys deterministically from names. If effective settings cannot be represented in v1, return an actionable conflict. Export is a read. CLI writes JSON to stdout and identifies locally excluded fields separately when requested. Roost does not overwrite the source file. Desktop export destination and review flow require UI approval. |

Use the existing versioned private IPC, capability negotiation, and `mutation.receipt`. CLI parity covers `config get`, `validate`, `apply`, `detach` and `export`. The CLI can pass a previously saved review fence and operation UUID. Receipt lookup uses the original method and canonical request parameters. GUI and CLI surface stable structured reasons for newer file, newer configuration, stale daemon, active or uncertain custody, duplicate root, ambiguous adoption, and unsupported schema. A fresh preview and deliberate apply resolve source or configuration conflicts. Each operation has one outcome for the entire configuration.

Check committed receipts before treating a changed or missing file, or a restarted daemon, as a fresh request. A replay of a committed mutation returns its original result and leaves current state alone. Changed arguments under the same UUID conflict. If acknowledgement is uncertain, look up the original receipt and refresh current state. A missing receipt is inconclusive. The CLI and desktop must never automatically resubmit.

Fresh attach, substantive apply, and detach require both worker and scheduler durable intents stopped, no pending replacement or recovery, and proven lease cleanup. Reuse the supervisor's existing custody checks, including reconciliation of completed prior guardian leases. Recheck under the supervisor mutation boundary. Apply never changes saved intent, signals a process, consumes an autostart decision, or authorizes Horizon. Configuration, ownership, profile bindings, revisions and the receipt commit together. A semantic change or ownership change advances the project revision and invalidates prepared launches. Byte-identical no-ops preserve revisions. An explicitly reviewed formatting-only update may record the new source hash while preserving configuration revisions and intent.

Read and parse the bounded file before acquiring the supervisor mutation lock. Commit only bytes matching the reviewed hash. The filesystem and SQLite have independent commit boundaries. If a later disk edit wins the race after the daemon's final file read, the reviewed snapshot is the effective configuration and a later source inspection reports the file as changed. Resolve group/watch and queue-discovery cache invalidation after commit where effective settings changed. The configuration file remains excluded from code-change restart batches, including under broad custom watch rules. No background source watcher or runtime probe is needed.

## Issue #20 onboarding handoff

The wizard can use the same read-only root inspection to detect and preview a portable file before registration. The user chooses whether to use the file. A selected file supplies the setup preview and ownership rather than being converted into editable local suggestions. Discovery remains a separate, explicitly consented daemon operation. No record is persisted before Finish.

The roadmap should use a future atomic setup mutation for Finish that reuses this parser and plan validation. In one transaction it revalidates the app root, duplicate status, reviewed file hash and setup options, inserts the registration and settings, and stores the receipt. This proposal does not add setup or discovery mutations now. A confirmed Finish exposes a separate Start action under the existing lifecycle and Horizon contracts.

## Approval and implementation sequence

The owner approved these contract decisions:

1. **Explicit attach/apply/detach and last-applied configuration.** A Git branch switch or broken source surfaces pending changes without silently changing the next launch.
2. **Ownership split.** Teams share supervisor configuration. Absolute PHP executables, group placement, autostart and alert/notification decisions stay local.
3. **Stable profile keys, reviewed first adoption and reversible retirement.** This gives a manifest predictable reconciliation and preserves local operational history.
4. **Approval before application, with stopped and cleaned services.** Prefer a stale-review conflict and a new preview over automatic rebase, merging, or process changes.

Implement the parser, store migration, IPC, CLI and daemon regressions first. Plan a separate review of any substantial desktop design with both UI/UX skills. Existing platform, accessibility and operational gates continue to apply.

Verification should cover invalid schema, duplicate and escaping inputs, symlinks and oversized files, export round-trips, first-link ambiguity, key rename/removal/reappearance, preservation of local settings and alert budgets, missing/invalid source, stale file and SQLite races, daemon restart, transaction rollback, lost replies, no-op revisions, worker and scheduler cleanup blocks, launch fencing, and a passive pre-registration preview. Verify watcher restart exclusions and no implicit lifecycle activity on real macOS.

The macOS ownership, retirement and watcher results are available alongside a reproducible contention measurement. [Backend verification report](portable-config-verification.md)

## CLI walkthrough

From a registered project's root, deliberately create or edit the file shown above. Stop its workers and scheduler through their normal lifecycle commands and verify cleanup before applying a substantive change. Use the target project's ID in these examples. Use a private scratch directory for the review files.

```sh
roost config validate "$ID"
roost config validate "$ID" | jq -e '.review' > review.json
OPERATION_ID=$(uuidgen | tr '[:upper:]' '[:lower:]')
roost config apply "$ID" --review review.json --operation-id "$OPERATION_ID"
roost config get "$ID"
roost config export "$ID" > portable-export.json
```

If the acknowledgement is uncertain, use `roost config apply "$ID" --review review.json --check-receipt "$OPERATION_ID"` with the original file. The same pattern applies to `config detach`, using `--configuration-hash` from `config get` in place of `--review`. A source file that is missing or invalid does not prevent detach after custody checks. Choose an export destination separate from the source so review happens before replacement.
