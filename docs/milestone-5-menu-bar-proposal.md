# Milestone 5.4 — Menu bar and notification navigation proposal

**Status:** The four directions have preliminary support in principle. Formal contract approval is pending review of this proposal; no production implementation is authorized by this document.

This is the fourth desktop slice in the approved Milestone 5 plan. It uses the approved menu-bar direction in [Roost UI v3](ui/README.md), the current event and helper contracts, and the independent Swift notification helper. It does not change daemon process ownership, add an installer, or move notification delivery into the GUI.

## Recommended scope

1. Add a native monochrome Roost status item while the desktop process is running.
2. Show daemon connectivity, a compact project/worker summary, helper delivery status, `Open Roost`, project-scoped navigation, and `Quit Roost` in its native menu.
3. On menu open, refresh one bounded dashboard snapshot and one helper-status read. Do not poll project summaries or queue metrics while the menu is closed.
4. Keep one bounded `event.subscribe` interest while the status item exists, using the existing shared subscription coordinator. It may mark recent attention state; it must not be used as proof that a worker is currently running. When the window is hidden, release log and metric interests and retain only this small event interest. On explicit UI Quit, release all desktop subscriptions.
5. Make project menu actions navigate to the project in the main window. Start, Stop, Restart, Horizon authorization, and mutations remain in the existing project workflows so the tray cannot bypass their confirmations, PHP preparation, revision fences, or mutation receipt recovery.
6. Allow a notification click to open or focus the GUI and navigate to a read-only crash or alert detail. The route can request a read and focus only; it cannot start, stop, restart, acknowledge, or edit anything.

The status item is part of the Tauri desktop process. Closing the window hides it and leaves the menu bar available. Explicit `Quit Roost` exits the desktop process, removes its status item, and releases desktop IPC. Neither action terminates the daemon, guardian-owned workers/scheduler, or standalone notification helper. If the GUI is quit, the helper remains able to deliver notifications; a click cold-starts the GUI through the URL scheme.

## Event, compatibility, and privacy contract

An event has a daemon-generated UUID and a sequence within the event-history lineage. The lineage is persisted in SQLite and survives ordinary daemon restarts. A newly initialized database receives a new lineage; restoring a backup can roll the event set and lineage backward. A restore that retains an earlier copy of the same lineage cannot prove that later events ever existed. Do not confuse event lineage with the boot-unique process or log lineage. The route carries the UUID and opaque event lineage together; neither value is an authorization token. `event.get` must require both and verify that the ID is retained in that lineage before returning it.

The event store currently retains up to 2,048 events and reports the pruned sequence boundary for history cursors. It does not retain an ID-to-sequence tombstone after pruning. Therefore a direct lookup cannot reliably distinguish a retention-expired UUID from a random or malformed-but-valid UUID that never existed. The recommended contract returns a generic `unavailable` result for either case, and a distinct `lineage_changed` result when the supplied lineage differs. The UI says “This event is no longer available” without claiming why. Do not add an ID tombstone table solely to distinguish those cases; it would add durable identifiers and retention/privacy obligations. If exact expired-versus-unknown classification becomes necessary, propose that storage change separately.

For a retained event, return only a privacy-reviewed typed summary: UUID, project/profile UUIDs, event kind, timestamp, process kind/slot where relevant, and the existing crash-report UUID when present. Resolve display names with nullable joins. If a project or profile was deleted, show a generic “Removed project” or “Removed profile” label and do not offer navigation to the missing record. A retained event may outlive its crash report; in that case show the event summary and an unavailable report state. Never return project paths, environment values, PHP arguments, queue names, credentials, output text, or arbitrary stored JSON from this lookup.

The additive `event.get` capability is negotiated independently. Older daemons continue to support the existing app and tray snapshot where their existing status capabilities allow it. If they lack `event.get`, a deep link opens the GUI to a read-only “Update Roost to open this event” state; do not scan `event.history` to simulate exact lookup. If `event.subscribe` is unavailable but `event.history` exists, use only the existing shared coordinator's bounded cursor polling fallback. If neither event capability exists, show attention as unavailable; do not start a new poller. Missing `notifications.helper.status` means helper state is unknown/unsupported, not disconnected or stopped. Never send new fields to an older daemon and never weaken existing mutation fences for compatibility.

## Snapshot freshness, feed ownership, and lifecycle

On desktop startup, the status item may render immediately with “Checking status” and begin one bounded dashboard refresh through the existing `daemon.status`/project snapshot path plus one helper-status read. This is a native/UI orchestration operation, not a new dashboard RPC. A successful snapshot is labeled with its observation time and negotiated daemon identity. On each menu opening, request one fresh snapshot and one helper-status read through a single-flight coordinator; while the read is pending, retain the previous values as stale/updating. A failed request leaves them visibly stale or unavailable. Do not run a periodic project-summary or queue-metrics poll while the menu is closed. An event frame marks attention/invalidation only; it is never evidence that a process is currently running. Display freshness, connection health, helper delivery state, and OS permission as separate facts.

The shared coordinator owns at most one event feed for the Tauri process. It has reference-counted tray and visible-window interests, one applied event checkpoint/lineage, and the existing bounded push/poll recovery. On the first successful daemon negotiation, the tray establishes an explicit `latest` baseline: events before that checkpoint are not presented as newly arrived tray attention; notification delivery remains the helper's responsibility. This is deliberate initial-position behavior, not a claim that no older events exist. Reconnect resumes the coordinator's applied cursor; it must not silently adopt a new latest position. If retention or lineage recovery is required, surface it in the existing status/warning region and explicitly reconcile before accepting a new checkpoint.

When the window is visible, its diagnostics can share the event feed and register their existing log and metric interests. When the window is hidden, minimized, or closed, native visibility handling releases all window-only log and metric interests even if the WebView is stalled. The tray's single event interest remains. Reopening creates a new window activation generation, performs a fresh dashboard read, then reacquires its visible-window interests; late registrations or responses from a displaced generation are rejected. Explicit `Quit Roost` releases all GUI/tray subscriptions and exits the desktop process. With zero window/tray interests there are no desktop feed reads. None of these transitions stop, restart, or reconfigure daemon-owned services or the independent notification helper.

The menu snapshot is canonical only for its observation time. Do not derive current worker state from event counts, helper receipts, notification presentation, stale snapshots, or missing capability responses. Project menu entries are navigation labels; clicking one reveals the project in the window and refreshes its canonical state there.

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
    "project_id":"project-uuid",
    "profile_id":"profile-uuid",
    "kind":"process_crash",
    "at":1797343000,
    "crash_id":"crash-uuid"
  },
  "display": {"project_name":"Admin", "profile_name":"Critical"}
}
```

Names are nullable with generic fallbacks when their records have been removed. The method returns explicit unavailable, expired, and lineage-changed outcomes. It never returns project paths, environment values, queue credentials, process arguments, or log output. Keep the event ID and lineage opaque to the UI. Add matching `roost event get ID --lineage VALUE` CLI read support for investigation and reproducible route tests; no mutation receipt is needed for this read.

The helper adds the bounded route token to notification `userInfo` only after it has durably recorded the event receipt. Proposed URL shape: `roost://event/<event-uuid>?lineage=<opaque-lineage>`. Validate scheme, host, exact path shape, size, duplicate parameters, UUID and lineage before routing. Reject user-info, explicit port, fragment, extra path segments, unknown or repeated query keys, control bytes, encoded separators, invalid UTF-8, and overlong input; decode once and compare the canonical parsed values. Do not log the full URL or lineage. Resolve the event through `event.get` on every cold and warm activation. A stale, missing/retained-expired, wrong-lineage, unsupported, or offline target opens the relevant view with a plain explanation and no mutation. If the daemon is offline, preserve the validated route in bounded GUI memory and offer bounded retry when connection returns; never substitute a latest event or search by UUID without lineage. A repeated activation for the same UUID/lineage is idempotent navigation. A late lookup from an older activation cannot overwrite a newer selected route. Deleted project/profile labels and missing crash reports use the generic read-only states described above.

Use the public [Tauri v2 deep-link plugin](https://v2.tauri.app/plugin/deep-linking/) if its current macOS cold/warm URL delivery and bundle registration meet the verification requirements. It documents an `onOpenUrl` event for delivered URLs. Pin Rust/JS plugin versions and keep URL validation in Roost; never trust the plugin event as authorization. Verify the installed API and bundle registration before adding it.

The helper remains the presenter and retains its existing singleton lock, journal, permission checks, retry policy, and OS-submission semantics. The GUI does not request notification permission or submit notifications. Enrich only notification text/userInfo with event kind and current approved project/profile display names, with a generic fallback. Do not include paths, queues, credentials, logs, or process details.

The custom route is untrusted navigation input, not a capability. Limit a route to 512 UTF-8 bytes. Accept only the exact `roost://event/<canonical-lowercase-uuid>?lineage=<32-lowercase-hex>` form, with one `lineage` query item. Reject user-info, explicit port, fragment, extra path segments, unknown or repeated query keys, control bytes, encoded separators, invalid UTF-8, and overlong input; decode once and compare canonical parsed values. Do not log the URL or lineage. Apply a scope-generation fence so a late lookup cannot replace a newer activation. Keep at most one pending route in memory; a newer valid activation replaces the pending one. Coalesce an identical in-flight activation, but a later user click performs a fresh `event.get` read. Repeated clicks are read-only and idempotent.

The custom route is untrusted navigation input, not a capability. No route may invoke `project.start`, `project.stop`, worker or scheduler mutations, alert acknowledgement, preference changes, or notification policy changes. It may only focus/open the existing GUI and issue the reviewed read. A failed, expired/unavailable, duplicate, offline, wrong-lineage, deleted-project, or incompatible-daemon lookup must not mutate state.

## Design concept — reuse the approved v3 menu-bar pattern

The reference already approves a monochrome rooster menu item, compact status, `Open Roost`, scoped project actions, and UI-only Quit. Use the operating system's native menu rendering; in Light and Dark appearances the menu inherits the active system appearance with identical order, labels, selection, and hierarchy. Do not build a custom popover or add another component library.

```text
Light appearance                         Dark appearance
[monochrome Roost icon]                  [monochrome Roost icon]
┌────────────────────────────┐           ┌────────────────────────────┐
│ Roost · Daemon connected   │           │ Roost · Daemon connected   │
│ 3 projects · 8/9 workers   │           │ 3 projects · 8/9 workers   │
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

Unknown, stale, unavailable, or disconnected values remain text states rather than zero counts. The windowed project screen remains the established Overview/Workers/Settings hierarchy and respects the 720 × 460 pt minimum. The menu is short and scroll-free; long project lists may be grouped into a native submenu with a final `Show all projects…` navigation item. No healthy-state badge, dashboard cards, or new status palette is introduced.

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
3. **Notification click-through:** add the helper's bounded URL metadata after durable receipt, Tauri cold/warm URL delivery, strict parser, read-only `event.get` resolution, duplicate activation handling, and unavailable states. Keep delivery/permission logic in the helper and route code unable to mutate.

If review shows the native menu and shared event-interest integration cannot be isolated safely, combine slices 2 and 3 only with an explicit rationale; do not combine the event-store prerequisite with desktop code by default.

## Resource verification

Measure each slice against a matched pre-change workload and report GUI host, WebKit, daemon, guardian, queue probes, and notification helper separately. Also report combined backend CPU using the established backend boundary; do not relabel the 12% backend envelope as a GUI-inclusive limit. Preserve the existing cumulative envelopes: core daemon CPU 5% of one core, incremental queue probing 7 percentage points, combined backend CPU 12%, daemon RSS 50 MB, ordinary local IPC p95 100 ms, and normal/stress storage 180/250 MiB. Measure menu-open snapshot and `event.get` latency, event frames and polling reads, subscription count, reconnect work, and CPU while the window is visible, hidden with tray active, and explicitly quit. Verify no project-summary or queue probes occur while the menu is closed and no event feed remains after UI Quit. Do not repeat the merged 60-minute Logs campaign for this menu feature.

The prior short live-Logs delivery latency and owner-run interaction/VoiceOver requirements remain open and are tracked in [the delivery verification](milestone-5-live-logs-delivery-verification.md). Preserve the Issue #6 frontend/reliability follow-ups, Issue #7 resource/database investigations, and all Milestone 6 release gates, including native notification permission/revocation/banner checks, Intel/minimum macOS, launchd, sleep/wake, signing, notarization, multi-day retention, storage recycling, and identity churn.

The significant contract decisions for owner review are: (1) allow additive read-only `event.get` with CLI parity, (2) retain exactly one event feed while the native status item is active and no log/metric interests while hidden, (3) keep tray project actions navigation-only, and (4) use the custom URL route above with read-only resolution. The visual concept intentionally reuses the already approved v3 menu-bar design.

## Review and acceptance plan

- Build deterministic tests for malformed URL inputs, duplicate/replayed clicks, cold and warm activation equivalence, unavailable/expired/wrong-lineage events, removed project/profile labels, and proof that route input issues no mutation.
- Exercise tray open/close, window close/hide, reopen, explicit Quit, reconnect, and daemon/helper process identity continuity. Verify only one shared event feed exists, log and metric feeds release while hidden, and no menu-open refresh multiplies on repeated openings.
- Verify latest snapshot freshness, unknown helper status, permission waiting, `journal_uncertain`, and offline/incompatible daemon wording.
- Keep explicit Horizon authorization in the existing project UI. Do not add tray Start/Stop, daemon restart, LaunchAgent installation, helper restart/management, or project mutations.
- Measure incremental tray/event-feed CPU, RSS, event frame and notification rates, menu-open snapshot IPC latency, and ordinary IPC p95. Preserve existing daemon and backend budgets and all prior Milestone 6 gates.
- Capture actual native menu and routed project-detail screenshots in Light/Dark and normal/minimum window size. Inspect focus, keyboard navigation, long project names, VoiceOver, and screen-reader labels. Manual fresh Don't Allow, permission revocation/restoration, and visible-banner checks remain open Milestone 6 release gates.

No production UI or backend work should start until the four significant contract decisions above are reviewed. After approval, split `event.get`/CLI prerequisites if needed, then implement the native menu and route in an independently reviewable PR.
