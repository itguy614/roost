# Guided project onboarding — concepts for owner review

Rendered concepts for the Roost Dashboard wizard with illustrative project values. These use the centralized Roost light and dark tokens. Native application captures will follow implementation and verification. Failure and uncertain-reply screens are shown at 720 × 460.

| Interaction | Light | Dark |
| --- | --- | --- |
| Choose a Laravel folder | [PNG](light-choose-folder.png) | [PNG](dark-choose-folder.png) |
| Check the project and choose portable or local ownership | [PNG](light-project.png) | [PNG](dark-project.png) |
| Consent to running Laravel discovery | [PNG](light-consent.png) | [PNG](dark-consent.png) |
| Inspect separate connection and queue defaults | [PNG](light-discovery.png) | [PNG](dark-discovery.png) |
| Recover from discovery failure or continue manually | [PNG](light-discovery-failed.png) | [PNG](dark-discovery-failed.png) |
| Configure or skip services | [PNG](light-setup.png) | [PNG](dark-setup.png) |
| Review actual file-owned settings | [PNG](light-portable.png) | [PNG](dark-portable.png) |
| Confirm the settings Finish will save | [PNG](light-review.png) | [PNG](dark-review.png) |
| Resolve an uncertain Finish reply | [PNG](light-uncertain.png) | [PNG](dark-uncertain.png) |
| Open the project or separately start selected services | [PNG](light-completion.png) | [PNG](dark-completion.png) |

Use the existing Clean UI and Roost design system in the production wizard. Keep the footer visible and let the body scroll. Left-align row headings and align multi-line cells to the first line. The source proposal is tracked in [Issue #20](https://github.com/itguy614/roost/issues/20).
