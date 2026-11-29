# Roost saved project and PHP settings native evidence

Source revision 94e51ead010f6c25e98d8c2fc800d24b73af6d8f. Captured from the optimized ad-hoc-signed Roost app on Apple Silicon macOS 26.6.2, connected to an isolated daemon and two disposable Laravel 13.43.0 projects. The runtime check resolves real Herd PHP. The running case used one Laravel worker and one scheduler. The uncertain case dropped a reply following a committed real save. The file-owned project was seeded in disposable fixture state.

| Screen | Light | Dark |
| --- | --- | --- |
| Settings | [PNG](light-overview.png) | [PNG](dark-overview.png) |
| Display name editing | [PNG](light-identity.png) | [PNG](dark-identity.png) |
| Provider menu | [PNG](light-provider-menu.png) | [PNG](dark-provider-menu.png) |
| Unsaved provider selection beside saved selection | [PNG](light-provider-draft.png) | [PNG](dark-provider-draft.png) |
| Explicit executable | [PNG](light-explicit-path.png) | [PNG](dark-explicit-path.png) |
| Successful runtime check | [PNG](light-resolved.png) | [PNG](dark-resolved.png) |
| PHP Info | [PNG](light-info.png) | [PNG](dark-info.png) |
| Unavailable executable | [PNG](light-unavailable.png) | [PNG](dark-unavailable.png) |
| Provider locked while services run | [PNG](light-restricted.png) | [PNG](dark-restricted.png) |
| Uncertain save and receipt actions | [PNG](light-uncertain.png) | [PNG](dark-uncertain.png) |
| Settings at 720 × 460 pt | [PNG](light-restricted-minimum.png) | [PNG](dark-restricted-minimum.png) |
| Minimum size, full-width restriction and Save/Cancel | [PNG](light-restricted-minimum-scrolled.png) | [PNG](dark-restricted-minimum-scrolled.png) |
| Minimum size, runtime actions after scrolling | [PNG](light-minimum-runtime.png) | [PNG](dark-minimum-runtime.png) |
| File-owned Settings at minimum size | [PNG](light-file-owned-minimum.png) | [PNG](dark-file-owned-minimum.png) |

The WebView harness verified full-width restriction text, visible Save and Cancel at minimum size, and focus restoration after closing PHP Info. It observed one update submission and one read-only receipt request per induced reply loss. Manual VoiceOver remains open.
