# Project diagnostics concepts

Illustrative concepts for owner review. The mockups use the centralized Roost theme and sample output. Production will use Clean UI controls and typed daemon reads.

| State | Light · 1016 × 670 pt | Dark · 720 × 460 pt |
| --- | --- | --- |
| Recent output | [PNG](light-logs.png) | [PNG](dark-logs.png) |
| Connection lost with a retained snapshot | [PNG](light-offline.png) | [PNG](dark-offline.png) |
| Stored crash report | [PNG](light-crash.png) | [PNG](dark-crash.png) |

The output area remains primary. Filter controls can wrap at small widths. Text and timestamps distinguish output and freshness without relying on color. Report details stay in the same pane and Back returns focus to the originating report. A profile name is shown if current or stored identity can resolve it. Otherwise the view uses the instance or profile ID provided by the daemon.

[Diagnostics proposal](../../milestone-5-diagnostics-proposal.md) · [Local concept source](concept.html)
