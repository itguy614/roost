# Milestone 5.4 Slice 3 — macOS deep-link registration spike

**Result: viable on the current development stack.** This was a disposable macOS app test; it did not modify Roost's bundle identity, LaunchServices registration, or notification permission state.

## Confirmed environment and result

- Host: Apple Silicon, macOS 26.6.2.
- Tauri: 2.11.5, using the repository's locked dependency set.
- `tauri-plugin-deep-link`: 2.4.0. Newer 2.6.x releases require Tauri 2.12 and do not match Roost's current Tauri pin.
- Disposable app bundle identifier: `dev.roost.spike.deeplink20261216`.
- Disposable URL scheme: `roost-spike-20261216`.
- Bundle was ad-hoc signed and passed `codesign --verify --deep --strict`.
- `Contents/Info.plist` contained `CFBundleURLTypes` with the exact disposable scheme.
- LaunchServices cold URL activation reached the app and was returned by `get_current()`.
- A warm URL activation reached `on_open_url` in the same app process.
- The cold and warm log entries contained the exact URL strings and distinct route values.

The plugin documentation and observed implementation agree that macOS scheme registration is static in the app bundle; runtime `register()` is unsupported. The production configuration therefore declares `roost` in `tauri.conf.json`. The plugin is a transport only: Roost validates the complete canonical URL and resolves event UUID plus persistent event lineage through read-only `event.get`.

## Reproduction outline

1. Create a disposable Tauri app with a unique bundle identifier and a unique scheme under `plugins.deep-link.desktop.schemes`.
2. Include `tauri-plugin-deep-link` and the `url` crate using the same Tauri-compatible dependency lock.
3. In application setup, install `on_open_url` and inspect `get_current()`.
4. Build an `.app`, ad-hoc sign it, verify its signature and inspect `Contents/Info.plist` for the URL type.
5. Install the bundle under `~/Applications`, invoke a route while no app process exists, then invoke a different route while that process remains running. Verify cold and warm delivery and process identity.

## Compatibility finding

The initially evaluated `tauri-plugin-deep-link` 2.6.x line was incompatible with Tauri 2.11.5 because it depends on Tauri 2.12. The locked 2.4.0 plugin compiled with the current application and passed the disposable cold/warm bundle test. Keep the plugin pinned until a deliberate Tauri upgrade is reviewed.

## Limits

This proves macOS bundle URL registration and cold/warm URL delivery for this development host and disposable ad-hoc signed app. It does not prove distribution signing/notarization, another macOS version or architecture, notification permission, OS notification acceptance/presentation, or click delivery from a Notification Center item. Those remain separate acceptance checks.
