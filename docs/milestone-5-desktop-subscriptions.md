# Milestone 5.3 — Desktop feed behavior

The native coordinator follows committed process metric rows and resource-threshold events only for the visible project Diagnostics scope. It keeps one socket slot per family. Reference counts share an activation, and each window visibility epoch fences late registrations. AppKit lifecycle notifications stop subscriptions during minimize and application hide even if the WebView cannot run. Closing the window uses the existing native close handler. Returning keyboard focus leaves a visible scope active.

Three steps have separate state:

1. Rust applies validated feed records to a pending invalidation and saves the opaque checkpoint together. Event attribution and record order are checked before the invalidation is applied.
2. The WebView drains a single native notification ticket to obtain the current scoped revisions and recovery status. A drained ticket can be followed by one new ticket. Native continues aggregating while the WebView is stalled. The bridge carries metadata and no record batches.
3. The Diagnostics scheduler applies the revision it captured before a successful canonical read. A newer revision and all work covered by a failed read remain pending. Snapshot freshness comes from that canonical read. A live socket and its heartbeats carry no freshness claim.

Automatic Process Metrics reads are five seconds apart when dirty, with a ten-second watchdog when live and a five-second snapshot fallback. Queue Metrics keeps its ten-second schedule. Latest Alerts reconciles every 30 seconds during fallback or before the live baseline is verified, including when the page is empty. With a verified live feed, it reconciles while the snapshot contains an active episode so closures can be observed without a corresponding feed event. Older pages and hidden views suspend this reconciliation. Manual Refresh remains available. Logs Pause, crash read triggers and pinned range cursors are independent of feed progress.

Native recovery resumes only the applied cursor for the active scope. It uses a maximum of four ordinary feed pages per turn and retries from two seconds up to 30 seconds. A legacy event page scan remains on its polling cursor until drained, including across hide and reopen. On retention, the canonical snapshot can become current while the durable gap notice remains visible. A changed lineage invalidates prior feed state and starts a retained scan for the replacement database. Capability fallback keeps the existing read model and preserves the applied cursor when available.

A failed bridge drain retries the same ticket. Native remembers its last acknowledged ticket and can return current metadata for a retry without clearing a newer notification. Interest retries reuse their epoch and revision. Each visible recovery turn has an initial attempt and up to three retries, with a two-second deadline per invocation. Obsolete registrations stop retrying. A dormant ticket can be retried by a new interest or an existing canonical read. Native keeps its single pending ticket throughout.

Set `ROOST_DESKTOP_FEED_DIAGNOSTICS=1` for development counters. They record timings and aggregate actions without project names, cursors or payloads. The [approved proposal](milestone-5-desktop-subscriptions-proposal.md) describes the broader interaction and release gates.
