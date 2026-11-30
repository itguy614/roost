# Portable configuration UI concepts

These are rendered design proposals for the existing project Settings area. The views use illustrative configuration. Production desktop work awaits owner design approval.

| Interaction | Light | Dark |
| --- | --- | --- |
| Changed file status in project Settings | [PNG](light-settings.png) | [PNG](dark-settings.png) |
| Review and apply explicit changes | [PNG](light-review.png) | [PNG](dark-review.png) |
| Apply blocked while services need cleanup at 720 × 460 | [PNG](light-blocked.png) | [PNG](dark-blocked.png) |

Settings shows the status of the portable file separately from the last applied configuration. The review compares current values with proposed settings, identifies retired profiles and local preferences that stay, and places blockers next to the Apply decision. More actions holds export and detach. Detach has its own confirmation.

Use the established Roost theme and existing Clean UI modal, table, button and menu components. Native interaction and accessibility verification follow implementation.
