# Guided onboarding native review

Production Roost source at `c12050e39b6379ee16e62951c6b58a63e703fbf1`. Captured from the optimized, ad-hoc-signed Apple Silicon macOS 26.6.2 app. Use the GitHub file view or its Download button to inspect a PNG at full resolution.

| View | Light | Dark |
| --- | --- | --- |
| Project folder picker entry | [PNG](light-project-choose.png) | [PNG](dark-project-choose.png) |
| Inspected folder and ownership | [PNG](light-project-folder.png) | [PNG](dark-project-folder.png) |
| Discovery consent | [PNG](light-discovery-consent.png) | [PNG](dark-discovery-consent.png) |
| Real Herd and Laravel discovery | [PNG](light-discovery.png) | |
| Local or portable service setup | [Local PNG](light-setup.png) | [Portable PNG](dark-setup.png) |
| Review, normal window | [PNG](light-review.png) | [PNG](dark-review.png) |
| Review, 720 × 460 pt | [PNG](light-review-minimum.png) | [PNG](dark-review-minimum.png) |
| Scrolled review, 720 × 460 pt | [PNG](light-review-minimum-scrolled.png) | [PNG](dark-review-minimum-scrolled.png) |
| Completion, 720 × 460 pt | [PNG](light-completion-minimum.png) | [PNG](dark-completion-minimum.png) |
| Validation and receipt recovery | [Invalid folder](light-invalid.png) | [Unconfirmed setup](dark-uncertain-minimum.png) · [Canonical duplicate](dark-duplicate.png) |

The native AppKit panel opened and cancellation left no registration. Normal confirmation could not be driven in this session. An in-process test driver supplied the remaining fixture folder URLs at the panel boundary. The screenshots show the production UI using a real daemon and full Laravel fixture. The uncertain setup capture uses a Unix socket relay that dropped a real committed Finish reply. The UI kept Escape from dismissing the pending request and recovered it with the original receipt. The test confirmed no service started and only one Finish went to the daemon.

The AppKit driver selected the 720 × 460 pt window. The modal body and footer measurements are in [layouts.json](layouts.json). The review reached its last row while the footer stayed visible in each appearance. Focus was checked in the native WebView on step transitions, on the uncertain notice, and when returning to Add project. Manual VoiceOver and human acceptance of the picker and keyboard behavior remain open.

[Resource data](resources.json) was collected at `367f21e`, before removing one unused template binding. It records two matched 30.29-second idle samples, one with Dashboard open and one with the Project step open. The shared optimized daemon supervised the same single saved, stopped fixture with queue probes disabled. The helper was outside this test. There was no PHP resolution or test-driver/relay traffic during the samples. A separate client collected daemon.status round-trip times. WebKit totals cover the newly started processes for each fresh launch.
