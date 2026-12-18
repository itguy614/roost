# Milestone 5.4 — Menu bar and notification navigation proposal

**Status:** Formal architecture review approved the four contract directions and owner-authorized PR #39, merged as `44e428dea07417637cf0be073fe36511ead25b13`. Slice 1 (`event.get`) merged in PR #40 as `311ad3149ea1912f3f9cdaff499789ecf78417b4`. Slice 2, native menu-bar integration, merged in PR #41 at head `be326a3bb29891ffb920458e1e30cf5995c510a0` (merge commit `eb966b88965361331ee5948e53c57327db6bc546`). Its accepted resource results and remaining owner-run keyboard/focus and VoiceOver checks are recorded in [the verification report](milestone-5-menubar-verification.md). The owner confirmed the tray screening limits below; the queue incremental limit remains supported by the accepted historical zero-versus-eight-project comparison in [queue-metrics.md](queue-metrics.md), not by the tray's combined 12% ceiling. The owner deferred the matched pre-tray GUI memory comparison to Milestone 6 integrated testing and approved temporary native disabled-row contrast when improving it would require a custom menu architecture. Slice 3, notification click-through, is authorized and in implementation on a focused branch. The disposable macOS cold/warm deep-link registration spike passed; see [its report](spikes/m5-deep-link-registration.md). The owner has granted conditional standing merge authorization for routine slices within the approved architecture: merge only the exact independently accepted head after applicable mandatory automated, resource, and safety gates pass and blocking findings are resolved. Explicitly nonblocking manual checks may remain tracked, but release gates are not waived; material architecture/scope changes, significant visual departures, acceptance-budget or safety changes, and blocking exceptions require fresh owner approval. Follow any more restrictive current owner direction.

This is the fourth desktop slice in the approved Milestone 5 plan. It uses the approved menu-bar direction in [Roost UI v3](ui/README.md), the current event and helper contracts, and the independent Swift notification helper. It does not change daemon process ownership, add an installer, or move notification delivery into the GUI.

## Recommended scope

1. Add a native monochrome Roost status item while the desktop process is running.
2. Show daemon connectivity, a compact project/worker summary, helper delivery status, `Open Roost`, project-scoped navigation, and `Quit Roost` in its native menu. Counts must cover the complete registered project set, not the currently visible Dashboard page; if a complete worker aggregate is unavailable, show it as unavailable rather than presenting a partial count.
3. On menu open, refresh one bounded dashboard snapshot and one helper-status read. Do not add tray-induced project-summary reads or queue probes while the menu is closed. Existing daemon-owned queue monitoring continues under its own opt-in and cadence.
4. Keep one bounded `event.subscribe` interest while the status item exists, using the existing shared subscription coordinator. It may mark recent attention state; it must not be used as proof that a worker is currently running. When the window is hidden, release log and metric interests and retain only this small event interest. On explicit UI Quit, release all desktop subscriptions.
5. Make project menu actions navigate to the project in the main window. Start, Stop, Restart, Horizon authorization, and mutations remain in the existing project workflows so the tray cannot bypass their confirmations, PHP preparation, revision fences, or mutation receipt recovery.
6. Allow a notification click to open or focus the GUI and navigate to a read-only crash or alert detail. The route can request a read and focus only; it cannot start, stop, restart, acknowledge, or edit anything.

The status item is part of the Tauri desktop process. Closing the window hides it and leaves the menu bar available. Explicit `Quit Roost` exits the desktop process, removes its status item, and releases desktop IPC. Neither action terminates the daemon, guardian-owned workers/scheduler, or standalone notification helper. If the GUI is quit, the helper remains able to deliver notifications; a click cold-starts the GUI through the URL scheme.

## Event, compatibility, and privacy contract

An event has a daemon-generated UUID and a sequence within the event-history lineage. The lineage is persisted in SQLite and survives ordinary daemon restarts. A newly initialized database receives a new lineage; restoring a backup can roll the event set and lineage backward. A restore that retains an earlier copy of the same lineage cannot prove that later events ever existed. Do not confuse event lineage with the boot-unique process or log lineage. The route carries the UUID and opaque event lineage together; neither value is an authorization token. `event.get` must require both and verify that the ID is retained in that lineage before returning it.

The event store currently retains up to 2,048 events and reports the pruned sequence boundary for history cursors. It does not retain an ID-to-sequence tombstone after pruning. Therefore a direct lookup cannot reliably distinguish a retention-expired UUID from a random or malformed-but-valid UUID that never existed. The contract returns generic `unavailable` for a valid UUID not retained in the matching lineage, and distinct `lineage_changed` when the supplied lineage differs. Malformed parameters retain the existing invalid-parameters response; unsupported method/capability retains the existing compatibility outcome. The UI says “This event is no longer available” without claiming why. Do not add an ID tombstone table solely to distinguish those cases; it would add durable identifiers and retention/privacy obligations. If exact expired-versus-unknown classification becomes necessary, propose that storage change separately.

For a retained event, return only a privacy-reviewed typed summary: UUID, project/profile UUIDs, event kind, timestamp, process kind/slot where relevant, and the existing crash-report UUID when present. Resolve display names with nullable joins. If a project or profile was deleted, show a generic “Removed project” or “Removed profile” label and do not offer navigation to the missing record. A retained event may outlive its crash report; in that case show the event summary and an unavailable report state. Never return project paths, environment values, PHP arguments, queue names, credentials, output text, or arbitrary stored JSON from this lookup.

The additive `event.get` capability is negotiated independently. Older daemons continue to support the existing app and tray snapshot where their existing status capabilities allow it. If they lack `event.get`, a deep link opens the GUI to a read-only “Update Roost to open this event” state; do not scan `event.history` to simulate exact lookup. If `event.subscribe` is unavailable but `event.history` exists, use only the existing shared coordinator's bounded cursor polling fallback. If neither event capability exists, show attention as unavailable; do not start a new poller. Missing `notifications.helper.status` means helper state is unknown/unsupported, not disconnected or stopped. Never send new fields to an older daemon and never weaken existing mutation fences for compatibility.

## Snapshot freshness, feed ownership, and lifecycle

On desktop startup, the status item may render immediately with “Checking status” and begin one bounded dashboard refresh through the existing `daemon.status`/project snapshot path plus one helper-status read. This is a native/UI orchestration operation, not a new dashboard RPC. A successful snapshot is labeled with its observation time and negotiated daemon identity. On each menu opening, request one fresh snapshot and one helper-status read through a single-flight coordinator; while the read is pending, retain the previous values as stale/updating. A failed request leaves them visibly stale or unavailable. Do not run a periodic project-summary or queue-metrics poll while the menu is closed. An event frame marks attention/invalidation only; it is never evidence that a process is currently running. Display freshness, connection health, helper delivery state, and OS permission as separate facts.

The shared coordinator owns at most one event feed for the Tauri process. It has reference-counted tray and visible-window interests, one applied event checkpoint/lineage, and the existing bounded push/poll recovery. On the first successful daemon negotiation, the tray establishes an explicit `latest` baseline: events before that checkpoint are not presented as newly arrived tray attention; notification delivery remains the helper's responsibility. This is deliberate initial-position behavior, not a claim that no older events exist. It does not replace retained Alerts history, alter the Alerts view's cursor, or change existing history navigation. Reconnect resumes the coordinator's applied cursor; it must not silently adopt a new latest position. If retention or lineage recovery is required, surface it in the existing status/warning region and explicitly reconcile before accepting a new checkpoint.

When the window is visible, its diagnostics can share the event feed and register their existing log and metric interests. When the window is hidden, minimized, or closed, native visibility handling releases all window-only log and metric interests even if the WebView is stalled. The tray's single event interest remains. Reopening creates a new window activation generation, performs a fresh dashboard read, then reacquires its visible-window interests; late registrations or responses from a displaced generation are rejected. Explicit `Quit Roost` releases all GUI/tray subscriptions and exits the desktop process. With zero window/tray interests there are no desktop feed reads. None of these transitions stop, restart, or reconfigure daemon-owned services or the independent notification helper.

The menu snapshot is canonical only for its observation time. Do not derive current worker state from event counts, helper receipts, notification presentation, stale snapshots, or missing capability responses. Project menu entries are navigation labels keyed by stable project UUID; clicking one reveals that project in the window and refreshes its canonical state there. Aggregate project counts must use the complete `project.list` result. Aggregate worker counts may be shown only after the summaries for the complete project set have been obtained within the bounded refresh; do not sum the current eight-row Dashboard page. If the complete set cannot be gathered within the refresh deadline or supported capabilities, render worker totals as unavailable. This uses existing reads and bounded concurrency; it does not add a daemon aggregate method or alter the Dashboard page.

## IPC and notification route

The existing `event.history` API is cursor-oriented and has no bounded lookup by stable event ID. Avoid scanning an event history to resolve a click. Add a read-only `event.get` contract:

```json
{"id":"event-uuid","lineage":"opaque-event-lineage"}
```

For a current event, return the typed event and privacy-reviewed display metadata only:

```json
{
  "event": {
    "id":"event-uuid",
    "sequence":"1234",
    "project_id":"project-uuid",
    "profile_id":"profile-uuid",
    "process_kind":"worker",
    "slot":0,
    "kind":"process_crash",
    "at":1797343000,
    "crash_id":null
  },
  "display": {"project_name":null, "profile_name":"Critical"}
}
```

`process_kind` is the typed worker/scheduler value, `slot` is the recorded slot, and `crash_id` is nullable. Display names are nullable and use generic text if the related row was deleted. The method returns the distinct `unavailable` and `lineage_changed` outcomes described above; invalid parameters and unsupported capability keep their existing outcomes. It never returns project paths, environment values, queue credentials, process arguments, or log output. Keep the event ID and lineage opaque to the UI. Add matching `roost event get ID --lineage VALUE` CLI read support for investigation and reproducible route tests; no mutation receipt is needed for this read.

The helper adds the bounded route token to notification `userInfo` only after it has durably recorded the event receipt. Proposed URL shape: `roost://event/<event-uuid>?lineage=<opaque-lineage>`. The helper remains responsible for opening that route on the notification's default action; notification delivery itself must continue when the GUI is absent.

Use the public [Tauri v2 deep-link plugin](https://v2.tauri.app/plugin/deep-linking/) if its current macOS cold/warm URL delivery and bundle registration meet the verification requirements. It documents an `onOpenUrl` event for delivered URLs. Pin Rust/JS plugin versions and keep URL validation in Roost; never trust the plugin event as authorization. Verify the installed API and bundle registration before adding it.

The helper remains the presenter and retains its existing singleton lock, journal, permission checks, retry policy, and OS-submission semantics. The GUI does not request notification permission or submit notifications. Enrich only notification text/userInfo with event kind and current approved project/profile display names, with a generic fallback. Do not include paths, queues, credentials, logs, or process details.

### URL trust boundary and activation behavior

The custom route is untrusted navigation input, not a capability. The public Tauri deep-link API supplies parsed `Url` values, so at the earliest supported native boundary validate the exact canonical serialized URL and apply a 512 UTF-8-byte limit to that serialization. LaunchServices/Tauri may normalize the original spelling and length before Roost receives it; rejecting the original pre-normalization text cannot be guaranteed. The standalone helper still validates its raw route string strictly before opening it. Accept only the exact `roost://event/<canonical-lowercase-uuid>?lineage=<32-lowercase-hex>` serialization with one `lineage` query item. Reject user-info, explicit port, fragment, extra path segments, unknown or repeated query keys, control bytes, encoded separators, invalid UUID/lineage and any noncanonical form still visible after parsing. Do not log the URL or lineage. Apply an activation-generation fence so a late lookup cannot replace a newer activation. Permit at most one actually outstanding native `event.get` request. Keep at most one pending route in memory; newer valid activations replace it, and an identical activation already being resolved is coalesced. Give the native request a bounded deadline; do not dispatch the pending route until the prior request has settled or its connection/task has been cancelled and joined. A timeout must close/release that request's transport before another lookup begins. A later user click performs a fresh `event.get` read. This bounds actual IPC work, not just UI state.

Resolve the event through `event.get` on every cold and warm activation, using `event_id + lineage`. A valid UUID not retained in that lineage yields generic unavailable; a different lineage yields `lineage_changed`; malformed URL/parameters and unsupported older-daemon capability keep their respective validation/compatibility states. If the daemon is offline, preserve the validated route in the single bounded pending slot and show a read-only waiting/unavailable state; retry only through bounded connection recovery or explicit user retry. Never substitute a latest event or search by UUID without lineage. Deleted project/profile labels and missing crash reports use the generic read-only states above. A route may only focus/open the existing GUI and request this read. It cannot start, stop, restart, acknowledge, edit preferences, change notification policy, or invoke any other mutation. All lookup outcomes are navigation-only and mutation-free.

## Design concept — reuse the approved v3 menu-bar pattern

The reference already approves a monochrome rooster menu item, compact status, `Open Roost`, scoped project actions, and UI-only Quit. Use the operating system's native menu rendering; in Light and Dark appearances the menu inherits the active system appearance with identical order, labels, selection, and hierarchy. Do not build a custom popover or add another component library.

```text
Light appearance                         Dark appearance
[monochrome Roost icon]                  [monochrome Roost icon]
┌────────────────────────────┐           ┌────────────────────────────┐
│ Roost · Daemon connected   │           │ Roost · Daemon connected   │
│ 3 projects · 8/9 workers¹  │           │ 3 projects · 8/9 workers¹  │
│ Notifications · Operational│           │ Notifications · Operational│
│                            │           │                            │
│ Open Roost                 │           │ Open Roost                 │
│ Projects               ›  │           │ Projects               ›  │
│                            │           │                            │
│ Quit Roost                 │           │ Quit Roost                 │
└────────────────────────────┘           └────────────────────────────┘

Projects submenu (each row is a scoped navigation action):
  Admin · 3/3 observed · Open in Roost…
  Billing · status unavailable · Open in Roost…
  Sandbox · 0 requested · Open in Roost…
```

¹ Counts are complete aggregates across all registered projects. If the bounded refresh cannot obtain complete coverage, show the worker total as unavailable; do not derive it from the visible Dashboard page.

Unknown, stale, unavailable, or disconnected values remain text states rather than zero counts. The windowed project screen remains the established Overview/Workers/Settings hierarchy and respects the 720 × 460 pt minimum. The menu is short and scroll-free; long project lists may be grouped into a native submenu with a final `Show all projects…` navigation item. No healthy-state badge, dashboard cards, or new status palette is introduced.

## Architecture review disposition

The formal architecture review approved the four directions: additive read-only `event.get` with CLI parity, one shared desktop event feed while the native status item exists, navigation-only project actions, and strict custom-URL read-only navigation. This revision records the requested clarifications: generic unavailable for IDs not retained in a matching lineage, distinct lineage and validation/compatibility outcomes, typed event fields, complete aggregate counts, one actual outstanding lookup, and preservation of Alerts history. The visual concept reuses the already approved v3 menu-bar design.

## Decisions and rationale

| Question | Recommendation | Rationale |
| --- | --- | --- |
| How does the menu learn about current process state? | One bounded dashboard snapshot on menu open; one shared event feed only for attention. | Existing daemon snapshot is authoritative; event history is not a current-process gauge. Avoid hidden queue/metrics polling. |
| Can a menu item mutate a project directly? | No; route to the existing project screen. | Reuses Horizon consent, runtime preparation, lifecycle eligibility, receipts, and visible confirmation. Prevents a second mutation/recovery path. |
| What does Quit mean? | Quit the GUI and its tray item only. | Existing lifecycle contract; daemon, workers, scheduler, and helper remain independent. |
| Who presents and authorizes notifications? | Existing standalone helper. | Keeps helper custody and OS permission behavior independent of GUI/window lifetime. |
| How is a click resolved? | New exact-ID `event.get` fenced by daemon event lineage. | Bounded, deterministic lookup; no unbounded event-history scan or client-side inference. |
| What if helper or daemon state is unavailable? | Show helper state as stale/unknown; route click to an unavailable detail state. | Never equate OS acceptance, presentation, or a stale heartbeat with successful delivery/current state. |
| What URL mechanism? | Public Tauri deep-link plugin after a small macOS cold/warm activation spike. | Reuse supported Tauri APIs while keeping route validation and authorization in Roost. |

## Reviewable implementation slices

Keep the work split where each slice has a meaningful standalone review:

1. **Backend event lookup prerequisite:** add read-only `event.get`, its independently negotiated capability, typed IPC and CLI parity, privacy-safe response, retention/lineage outcomes, and store/daemon tests. Existing clients and capabilities remain unchanged.
2. **Native tray integration:** add the status item and native menu, dashboard/helper reads on startup/menu-open, shared event-interest ownership, native hide/reopen behavior, and UI-only Quit. Project actions only open project detail. This slice can ship without notification click-through.
3. **Notification click-through:** first run the approved disposable Tauri deep-link spike to verify macOS bundle registration and actual cold/warm URL delivery. After it passes, add the helper's bounded URL metadata after durable receipt, strict parser, read-only `event.get` resolution, duplicate activation handling, and unavailable states. Keep delivery/permission logic in the helper and route code unable to mutate.

If review shows the native menu and shared event-interest integration cannot be isolated safely, combine slices 2 and 3 only with an explicit rationale; do not combine the event-store prerequisite with desktop code by default.

## Resource verification

Measure each slice against a matched pre-change workload and report GUI host, WebKit, daemon, guardian, queue probes, and notification helper separately. Also report combined backend CPU using the established backend boundary; do not relabel the 12% backend envelope as a GUI-inclusive limit. Preserve the existing cumulative envelopes: core daemon CPU 5% of one core, incremental queue probing 7 percentage points, combined backend CPU 12%, daemon RSS 50 MB, ordinary local IPC p95 100 ms, and normal/stress storage 180/250 MiB. Measure menu-open snapshot and `event.get` latency, event frames and polling reads, subscription count, reconnect work, and CPU while the window is visible, hidden with tray active, and explicitly quit. Verify no project-summary or queue probes occur while the menu is closed and no event feed remains after UI Quit. Do not repeat the merged 60-minute Logs campaign for this menu feature.

The short live-Logs delivery latency, retained catch-up, and focused sequence reconciliation are accepted and closed; see [the delivery verification](milestone-5-live-logs-delivery-verification.md). Physical scrolling, clipboard, keyboard/focus, and VoiceOver acceptance remain open. The short test does not reconcile all records from the earlier hour-long campaign. Preserve the Issue #6 frontend/reliability follow-ups, Issue #7 resource/database investigations, and all Milestone 6 release gates, including native notification permission/revocation/banner checks, Intel/minimum macOS, launchd, sleep/wake, signing, notarization, multi-day retention, storage recycling, and identity churn.

### Owner-approved tray-specific screening limits

These additional screening limits are owner-approved. CPU values are relative to one logical core. Combined frontend CPU includes the GUI host and all attributable WebKit processes. Measure quiet/noisy tray-only CPU with the main window hidden, and compare incremental daemon CPU with a matched same-workload baseline.

| Measurement | Owner-approved maximum |
| --- | ---: |
| Quiet tray-only combined GUI host + WebKit CPU | 1% average |
| Noisy event tray-only combined GUI host + WebKit CPU | 2% average |
| Quiet incremental daemon CPU attributable to tray | 0.5 percentage points |
| Menu-open status refresh latency | p95 ≤ 1 s |
| Retained `event.get` local IPC latency | p95 ≤ 100 ms |

Preserve existing backend envelopes; do not redefine the 12% combined backend CPU limit as GUI-inclusive. Establish matched tray memory baselines before proposing any additional absolute memory ceiling. Do not force garbage collection or recreate the WebView for favorable measurements. Measure the one event feed, hidden-window zero log/metric interests, no additional closed-menu project-summary reads/probes, and zero desktop subscriptions after GUI Quit. Existing daemon-owned queue monitoring and independent helper delivery continue.

## Review and acceptance plan

- Build deterministic tests for malformed URL inputs, duplicate/replayed clicks, cold and warm activation equivalence, unavailable IDs including those outside retained history, wrong-lineage events, removed project/profile labels, and proof that route input issues no mutation.
- Exercise tray open/close, window close/hide, reopen, explicit Quit, reconnect, and daemon/helper process identity continuity. Verify only one shared event feed exists, log and metric feeds release while hidden, and no menu-open refresh multiplies on repeated openings.
- Verify latest snapshot freshness, unknown helper status, permission waiting, `journal_uncertain`, and offline/incompatible daemon wording.
- Keep explicit Horizon authorization in the existing project UI. Do not add tray Start/Stop, daemon restart, LaunchAgent installation, helper restart/management, or project mutations.
- Measure incremental tray/event-feed CPU, RSS, event frame and notification rates, menu-open snapshot IPC latency, and ordinary IPC p95. Preserve existing daemon and backend budgets and all prior Milestone 6 gates.
- Capture actual native menu and routed project-detail screenshots in Light/Dark and normal/minimum window size. Inspect focus, keyboard navigation, long project names, VoiceOver, and screen-reader labels. Manual fresh Don't Allow, permission revocation/restoration, and visible-banner checks remain open Milestone 6 release gates.

Slice 1 is complete in merged PR #40. Slice 2 implementation is returned for independent review in a focused draft PR; consult the verification report for measured results and remaining native/resource acceptance. Slice 3 still requires its own independent review and explicit owner merge authorization, with the accepted deep-link spike beforehand.
