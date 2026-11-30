# PR #28 review follow-up — native evidence

Captured from the optimized locally signed build at `8ea50b2a01d7acaebe721ae14d24f41fab0f9d1e` on Apple Silicon macOS 26.6.2. The native desktop used a real disposable daemon and fixture project.

| State | Light | Dark |
| --- | --- | --- |
| Review comparison | [PNG](light-review.png) | [PNG](dark-review.png) |
| Stale Apply rejection and automatically refreshed invalid source | [PNG](light-stale-review.png) | [PNG](dark-stale-review.png) |
| Apply blocked while workers run at 720 × 460 pt | [PNG](light-blocked-minimum.png) | [PNG](dark-blocked-minimum.png) |
| Scrolled comparison distinguishing one comma-containing watch pattern from two separate patterns | [PNG](light-blocked-minimum-scrolled.png) | [PNG](dark-blocked-minimum-scrolled.png) |

The smoke verified that the rejection remained visible, the dialog stayed closed after rejection, and the saved provider stayed unchanged. It also verified that the comparison scrolls at minimum size and that the footer remains visible. The native Save confirmation remains an owner acceptance check. [Fixture and verification steps](https://github.com/itguy614/roost/blob/8ea50b2a01d7acaebe721ae14d24f41fab0f9d1e/apps/desktop/README.md#owner-acceptance-for-the-native-export)
