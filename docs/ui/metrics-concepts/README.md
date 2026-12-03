# Project Metrics and Alerts design concepts

Illustrative WebKit renders using Roost's theme tokens and synthetic readings. These show the proposed layout and information hierarchy. Production uses published Clean UI controls with typed daemon reads.

| State | Light · 1016 × 670 pt | Dark · 1016 × 670 pt | Light · 720 × 460 pt | Dark · 720 × 460 pt |
| --- | --- | --- | --- | --- |
| Process history with a sampling gap | [PNG](light-process.png) | [PNG](dark-process.png) | [PNG](light-process-minimum.png) | [PNG](dark-process-minimum.png) |
| Queue current with zero, stale and unsupported rows | [PNG](light-queue.png) | [PNG](dark-queue.png) | [PNG](light-queue-minimum.png) | [PNG](dark-queue-minimum.png) |
| Alerts with restart attempt accounting | [PNG](light-alerts.png) | [PNG](dark-alerts.png) | [PNG](light-alerts-minimum.png) | [PNG](dark-alerts-minimum.png) |

Process history centers the selected generation's series, shows the missing span, and provides a keyboard-accessible data view. Current queue readings preserve the difference between a confirmed zero and a separately timestamped stale observation. Alerts keep the episode lifecycle and restart attempt accounting in separate columns. At minimum size, secondary detail may scroll while the selected controls and primary data stay together.

[Architecture and decision proposal](../../milestone-5-metrics-alerts-proposal.md) · [Concept source](concept.html)
