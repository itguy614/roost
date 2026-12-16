# Milestone 5.4 Slice 3 — Notification click-through verification

This slice adds navigation from a delivered notification to the retained event that created it. It does not change notification authorization, daemon event storage, lifecycle state, or delivery policy.

## Contract and implementation

- The standalone Swift helper adds a canonical `roost://event/<uuid>?lineage=<32-lowercase-hex>` URL to an accepted notification only after its receipt and attempt are durably journaled.
- The helper validates the URL again when the operator activates a notification. It opens the URL through macOS; it does not start the GUI directly or perform a daemon mutation.
- The Tauri app registers the `roost` scheme in the application bundle. Its Rust coordinator handles cold and warm activation, bounds active event lookups to one and retains only the latest pending route. A five-second lookup deadline and revision fencing prevent stale results from replacing the latest activation.
- The GUI revalidates the URL and uses only the read-only, lineage-fenced `event.get` capability. It shows a generic unavailable state when a valid event ID is not retained, distinguishes lineage change and older-daemon capability states, and offers navigation only when the current project is still present.
- The helper's optional display enrichment uses the typed event projection with a 500 ms deadline. Failure falls back to generic Project/Worker/Scheduler labels and does not delay or prevent delivery.
- The response/UI omit paths, environment values, queue names, arguments, credentials, event JSON, and logs. Opening or dismissing a route does not acknowledge an alert or change delivery state.

## Automated verification

- Rust workspace formatting, strict Clippy, and workspace tests passed. The daemon integration suite includes typed event lookup and compatibility coverage.
- Desktop Rust formatting and strict Clippy passed; 50 desktop tests passed and six environment-dependent daemon integration tests were ignored by their existing configuration.
- Frontend lint, typecheck, and production build passed. Focused Dashboard/native readiness and route tests passed (20/20); the PortableConfiguration file passed alone (19/19).
- The full frontend run reported 192 passed and one failure: `PortableConfiguration.test.ts > requires a fresh review after a scheduler observation is changed`. This is the previously tracked intermittent scheduler-observation failure from Issue #6; the isolated file passed. No assertion or deadline was changed.
- The notification helper test script passed 13 tests. A Swift release build also completed.
- A 100-call retained `event.get` CLI+IPC sample on the disposable event fixture measured p95 4.008 ms (median 3.561 ms, max 4.321 ms), including CLI startup. This is a local fixture screen, not a loaded-system guarantee.
- The production frontend bundle is 674.91 kB minified (212.14 kB gzip). Vite continues to report the existing >500 kB chunk warning; its threshold was not changed.

## Native verification

On Apple Silicon macOS 26.6.2, the optimized Tauri app built from this change registered `roost` in `Info.plist`; `codesign --verify --deep --strict` passed for its ad-hoc development signature. The production binary hash from the final local build was `46bf82287243a030a4debfcceb94c2289c98b6438e3da9f6fe996a3dee30e58e`.

A disposable daemon contained one retained worker crash event. Cold LaunchServices activation resolved the event and showed its project/profile display names, worker slot, local timestamp, and presence of a crash report reference. A warm activation of the same canonical URL left the GUI PID unchanged (`9058`) and preserved the resolved route. The daemon continued running independently. Actual click activation from a Notification Center item was not demonstrated in this run.

Actual optimized native screenshots, visually inspected after capture:

- [Resolved event, Light](ui/evidence/m5-notification-clickthrough/event-resolved-light.png)
- [Resolved event, Dark](ui/evidence/m5-notification-clickthrough/event-resolved-dark.png)
- [Unavailable event, Dark](ui/evidence/m5-notification-clickthrough/event-unavailable-dark.png)

The separate [deep-link registration spike](spikes/m5-deep-link-registration.md) records cold and warm scheme delivery in a disposable app. It does not establish notification authorization or visible notification presentation.

## Remaining acceptance

This is development-build verification on the current Apple Silicon/macOS host. Fresh Allow/Don't Allow choices, live System Settings permission revocation/restoration, OS acceptance and actual Notification Center delivery/banner presentation remain mandatory Milestone 6 acceptance checks. Distribution signing/notarization, Intel macOS, minimum macOS, launchd, physical sleep/wake, and manual VoiceOver checks remain open. The ad-hoc signature and this host's URL registration do not close those gates.
