# Guided project onboarding proposal

The owner approved the contract and visual concepts. The daemon and CLI prerequisite merged in [PR #29](https://github.com/itguy614/roost/pull/29). [Issue #20](https://github.com/itguy614/roost/issues/20) supplies the approved product requirements. The [Milestone 5 roadmap](milestone-5-plan.md), [engineering specification](../SPEC.md), and [portable configuration contract](portable-config-proposal.md) govern implementation.

## Approved decisions

| Decision | Recommendation and rationale |
| --- | --- |
| Finish transaction | Register the project, save the selected configuration, create the original mutation receipt, and commit once. A rejection leaves no project or service rows. This avoids compensating deletes and lets the normal receipt lookup recover a lost response. |
| Discovery before registration | Use a daemon-owned candidate root and explicit per-attempt consent. Reuse the existing provider probe and Laravel bootstrap bounds. Return an ephemeral result with independently available sections so a partial failure can still inform manual setup. |
| Portable file | Offer an explicit choice to use the reviewed file or set up locally. File mode uses the manifest's actual values. Local mode leaves the file untouched. The final review records what the owner selected and the daemon rechecks that decision at Finish. |
| Completion | Save stopped intent for both service families. Present a separate Start services action after a confirmed commit and a fresh eligibility read. Startup uses the existing independent worker and scheduler actions and receipts. |

## Additive IPC

The wire details are documented in the [IPC v1 reference](ipc-v1.md#guided-project-setup).

| Method | Request | Response and behavior |
| --- | --- | --- |
| `project.setup.inspect` | Absolute directory path | Canonical Laravel root and root identity, folder-derived display name, supported PHP providers, duplicate registration when present, and sanitized portable source status or manifest summary. Reuse the conventional-path reader from PR #27. Inspect does not invoke PHP or persist anything. |
| `project.setup.discover` | Inspected root and identity, selected provider and explicit bootstrap consent | Independent outcomes for resolved PHP executable/version, Laravel version, effective default connection, its driver/default queue, other connections, incomplete static queue suggestions, and Horizon metadata. Scoped to the inspected folder and provider. No registration or persistent cache publication. |
| `project.setup.review` | Root identity and selected configuration | Normalized settings, availability warnings, validation blockers, and an opaque review fence bound to daemon instance, root, source observation, and normalized settings. No PHP or durable writes. |
| `project.setup.finish` | Exact reviewed payload and fence, original idempotency UUID | One receipt describing the saved project, service IDs and configuration, and stopped desired states. A conflict requests a new review. Read recovery uses existing `mutation.receipt` with the exact original request and UUID. |

Advertise each capability independently in IPC v1. Preserve the existing `project.add` and registered-project discovery contracts. The wizard requires the complete setup capability set, including `mutation.receipt`, and shows an update message on older daemons. CLI parity uses the same narrow contracts for inspecting, discovery with explicit consent, reviewing a bounded settings file, finishing from the exact approved review and checking its receipt. A saved review contains setup settings and opaque fencing data. It carries no discovery output or credentials.

## Candidate root and discovery

- Reuse canonical registration validation, including `artisan`, canonical duplicates, and shared-watch boundaries. Bind inspection to the canonical path and filesystem identity. A selected nested Laravel root is valid. Recursive directory search and group setup are separate work.
- Require an explicit **Run discovery** action after explaining that bootstrapping Laravel may execute local project code. Folder inspection and portable preview do no application work. Retry is deliberate. Changing folder or provider invalidates the result and requires a new discovery decision. Continue manually is available if PHP or the Laravel app cannot be inspected.
- Build the discovery response from a capped, typed projection. Read only allowlisted effective configuration fields, including a symbolic configured default queue from the default connection where the driver defines one. Keep **default connection**, **configured default queue**, **PHP runtime**, and **Laravel version** separate. A missing or unverifiable value stays unavailable. Base incomplete suggestions on bounded static inspection. Composer metadata detection can report Horizon presence or unknown. Credentials, raw environment, full config, provider output and bootstrap output stay outside the response and logs.
- Share the daemon's current discovery capacity and bounded process containment. Resolve PHP once, reuse it for version check and Laravel bootstrap, and give all stages one absolute 4.5-second work budget under the five-second IPC read timeout. Cap resolution at 1.45 seconds and the bootstrap stage at 2.4 seconds, both including probe cleanup. Read PHP and Laravel versions from a successful bootstrap. If bootstrap fails, a short isolated version check can use remaining time. Bound optional static suggestions by remaining time, files and bytes. Return partial results when the remaining budget cannot safely cover a stage. Prove the budget under load before exposing the contract. Never hold supervisor or SQLite write locks during PHP or scanning. A cancelled UI request abandons the result immediately. Cancel server work only through an existing safe owned-probe mechanism, otherwise let deadline and custody cleanup complete before its permit is released. Pin the verified root with a directory descriptor for the PHP working directory and open the Laravel bootstrap files relative to it. Recheck path identity before returning. Optional Horizon inspection caps Composer files at 256 KiB each, reporting unknown when a file exceeds that cap. Worker launch retains its existing independent Horizon check.
- Use the known worker-capable database and Redis drivers for the initial recommendation. Treat sync, null and detected Horizon as having no automatic Roost worker recommendation. Projects can keep queues with Horizon while configuring Roost's scheduler and watcher. Deliberate manual and portable worker profiles still use the existing launch guard. Permit manual configuration for other drivers with an explicit unverified label. Keep this classification separate from the queue-depth allowlist. Do not infer that a portable worker, queue connection or executable is operational from syntax alone.

## Exact setup and commit semantics

**Local setup.** Default the project name to the selected directory name and expose the supported provider choices. Recommend one enabled profile named **Default**, one instance, and existing recovery defaults for a verified supported asynchronous connection. Use an empty ordered queue list for **Connection default**, even if discovery shows a specific queue name. Explicit queues preserve their order. Allow manual entry or skip. Scheduler, watching and project autostart begin off. Explain that file watching only restarts profiles configured for code changes. Setup may finish without configured services or an available PHP installation.

**Use portable file.** Use the existing v1 parser, stable keys, project/provider settings, worker rules, scheduler and watch values with the existing ownership semantics. File-owned fields are read-only in the wizard. The user chooses local setup explicitly to edit them independently. No project path or executable path is imported from the manifest. New local autostart and notification preferences begin off. A concurrent registration never adopts or changes the other client's saved intent or preferences.

**Review fence and filesystem boundary.** Use the same last-read snapshot semantics as portable Apply. Reopen the root and recheck identity, valid Laravel shape, provider settings, limits, duplicate/shared-root exclusions and review inputs before fresh Finish. For portable attachment, bind exact source bytes and parser result, then recheck the digest and configuration choice under the mutation boundary. Local setup records the observed classification and exact digest of a valid file that was deliberately left unattached. If a valid source appears, disappears, or changes since that review, return a conflict and request a fresh explicit ownership decision. Edits within the same missing or invalid local source state need no byte fence because no source bytes are persisted. A later filesystem edit after the final read leaves only the reviewed snapshot in SQLite, matching PR #27. Publish any watch state after commit, with stopped service intent and no process lifecycle action.

**Atomic mutation and receipts.** Reuse `Store::try_mutate` and the existing daemon mutation boundary. Prepare and normalize outside the supervisor lock. Inside the transaction, recheck uniqueness and relevant configuration constraints and make a final bounded source read to confirm the classification and any valid digest. Insert the registration, optional local service profiles or portable bindings, and the receipt together. Reuse the portable planner and watch checks. Stable project, worker and scheduler UUIDs are returned in the receipt. Check an already committed matching receipt before rejecting a fresh read of the source, and recheck in the transaction for concurrent requests. Different arguments under the same UUID conflict. A missing receipt is inconclusive. Preserve the request in the existing in-memory bridge coordinator while the app is open. Reconcile using current project observations after a lost reply, and after a GUI restart use current project registration rather than inferring absence or creating a second mutation. A conflicting canonical registration opens the existing project only by user choice.

**Completion.** Show exactly what the receipt saved and state that services are stopped. The completion view is the default destination after a confirmed Finish. Offer **Open project** and separate **Start services** with independent service selection based on fresh status and saved settings. Keep services that current eligibility marks unavailable or recovery-blocked out of default selection. An earlier PHP discovery failure is advisory. Check the runtime and existing launch fences on the deliberate Start action. Require the established explicit Horizon confirmation for workers. Deselect workers to start only the scheduler without that confirmation. A definitive failure may be reported alongside the other selected service's outcome. An uncertain submission pauses further startup actions until reconciled. Report per-service acceptance separately from actual running state. A launch failure leaves the saved registration and preferences intact.

## Desktop interaction

The light and dark concepts show the main flow, manual fallback, portable setup and uncertain Finish at minimum size. [Rendered concepts](https://github.com/itguy614/roost/tree/f58f2f683d31e99fac32308863d337a3600d2362)

Use a single focused Clean UI modal over the existing Dashboard. Keep one active step and a persistent footer. The step heading gets focus after navigation, errors announce and retain the draft, Cancel restores focus to Add Project, and Escape during an uncertain commit must preserve the reconciliation path. Keep the modal scrollable at 720 × 460 pt with the footer visible. Preserve valid edits when going Back. Valid portable settings get a side-by-side review in the Setup step and an ownership summary at Finish. Status and failures remain visible when the window is reopened. Settings remains the editing surface after setup.

| Step | Primary action and supporting controls |
| --- | --- |
| Project | Native **Choose folder**, read-only canonical root, display name and provider, and explicit portable/local choice when applicable. |
| Discovery | **Run discovery**, **Retry**, or **Continue manually**. Show consent before bootstrapping. Separate default connection, driver and configured queue. Put secondary observations in progressive disclosure. |
| Setup | Confirm or skip the recommended worker. Offer ordered queues and advanced options only when requested. Scheduler and watching use compact independent controls. |
| Review | **Finish** saves the summarized settings. Back preserves draft choices. Use an actionable conflict with deliberate re-review when the file, directory or settings changed. |
| Completion | **Open project** as the safe path and a clearly separate **Start services** action. Show saved and startup results independently. |

Use the Roost theme and public Clean UI modal, inputs, select, checkbox, alert and table APIs. The desktop wizard uses the published `CuiStepper` with the five approved labels, a zero-based active step, and non-clickable steps. Use Back and the step’s primary action to navigate so the indicator cannot bypass validation or consent. Feature-load the wizard on demand. Use persistent notices for uncertainty, errors and partial start outcomes. [Roost visual reference](ui/README.md) · [Apple data-entry guidance](https://developer.apple.com/design/human-interface-guidelines/entering-data)

The desktop bridge checks the complete setup capability set before the picker or a fresh setup RPC. On Completion the bridge reads current scoped worker and scheduler eligibility on demand. Each deliberate Start compares the presented configuration fence with the prepared executable and fresh scoped eligibility before calling its existing lifecycle method on the same negotiated IPC connection. A definitive rejection is recorded for that service. A missing response pauses any remaining starts and uses read-only recovery for the submitted service. The daemon remains authoritative when configuration or lifecycle changes between the read and mutation.

## Work and verification after approval

1. **Backend prerequisite.** Add focused typed IPC and CLI coverage in `roost-ipc` and `roost-cli`. Reuse registration, probe, portable planning and mutation code in `roost-daemon`, `roost-providers` and `roost-store`. Add integration tests for root swaps and duplicates, missing PHP, subprocess bounds, sanitized default queue and version projection, source races, all-or-nothing rollback after injected late writes, and lost replies across daemon restart. Benchmark discovery saturation against concurrent supervision and status reads.
2. **Desktop wizard.** Review the backend separately. Implement the approved concepts in `apps/desktop` behind narrow window capabilities. Test consent, stale responses, Back and Cancel, default versus explicit queues, supported and unknown drivers, manual/no-service and portable choices, blocked Finish, receipt recovery, separate Start/Horizon and partial startup outcomes. Verify the actual signed development app on macOS at normal and minimum sizes with native picker interaction and light/dark screenshots. Exercise a real nested Laravel root and a path with spaces. Measure GUI launch, idle and active resource costs separately from the daemon and PHP helpers.

Carry manual VoiceOver, privacy-safe diagnostics, bundle tracking and the existing Milestone 6 platform, resource and release gates. This slice excludes recursive monorepo discovery, group registration, Laravel file edits, dependency installation, infrastructure setup, and automatic Horizon launch.

## CLI verification

The commands below use an unregistered Laravel root and a separate scratch directory for request files, with the daemon already running. They assume the root has no portable file. For a valid file, use `source: {state: "valid", hash: …}` from Inspect and `settings: {owner: "portable"}` to adopt it. A deliberate local setup can use the same valid-file observation with `owner: "local"`.

```sh
roost project setup inspect "$APP" | jq '.root' > root.json
roost project setup discover root.json --provider herd --allow-bootstrap
jq -n --slurpfile root root.json '{
  root: $root[0], source: {state: "missing"},
  settings: {owner: "local", name: "Setup QA", provider: "herd",
    worker: {key: "default", name: "Default", connection: "database", queues: []},
    scheduler: true, watching: false}
}' > draft.json
roost project setup review draft.json | jq -e '.reviewed' > reviewed.json
OPERATION_ID="$(uuidgen | tr '[:upper:]' '[:lower:]')"
roost project setup finish reviewed.json --operation-id "$OPERATION_ID"
roost project setup finish reviewed.json --check-receipt "$OPERATION_ID"
```

The discovery command is optional. The sample connection must match the configuration the user approves. Finish leaves both services stopped. Use separate project and scheduler lifecycle commands to start configured services deliberately.
