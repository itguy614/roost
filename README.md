# Roost portable project settings — native verification

Optimized macOS application from source commit `61455490fcd6a49d6d1ebd1a60e6e591bc5f2f48`, built and locally signed on Apple Silicon macOS 26.6.2. Captures use the production UI in the native window, connected to a real daemon and disposable fixture project with deterministic queue workers.

| State | Light | Dark |
| --- | --- | --- |
| Project Settings with a changed file | [PNG](light-settings.png) | [PNG](dark-settings.png) |
| Review comparison, including multi-line values | [PNG](light-review.png) | [PNG](dark-review.png) |
| Daemon rejects a review after the source changes | [PNG](light-stale-review.png) | [PNG](dark-stale-review.png) |
| Running workers block Apply at 720 × 460 pt | [PNG](light-blocked-minimum.png) | [PNG](dark-blocked-minimum.png) |
| Scrolled review at minimum size | [PNG](light-blocked-minimum-scrolled.png) | [PNG](dark-blocked-minimum-scrolled.png) |
| Missing file leaves applied settings active | [PNG](light-missing.png) | [PNG](dark-missing.png) |

The native smoke verified Cancel focus return, the full-width cleanup warning, first-line table alignment, and scroll access at minimum size. The real daemon confirmed that a stale-file attempt left the old provider in place, and that a fresh Apply after cleanup changed configuration without launching a worker or scheduler. Detaching after deleting the file returned the project to local ownership.

[Resource measurements](resource.json) cover a 15-second idle Settings observation with the interaction driver stopped and a separate status client at 2 Hz. CPU is expressed as a percentage of one core. RSS figures are sampled peaks. This is a targeted observation with stopped services.
