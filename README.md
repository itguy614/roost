# Project Diagnostics verification

Production source at `aab677b140129fd332ef3f1c062566f1f0be755d`. Signed native Apple Silicon macOS build. The ordinary captures use `3bb0a73`, before tightening the excerpt cap. The final workload captures and measurements use `aab677b`. Both builds use the same diagnostics UI.

| State | Light | Dark |
| --- | --- | --- |
| Worker output snapshot | [Normal](light-logs.png) | [Normal](dark-logs.png) |
| Scheduler stderr filter | [Normal](light-scheduler.png) | [Normal](dark-scheduler.png) |
| Stored worker crash, retained stderr | [Normal](light-crash.png) | [Normal](dark-crash.png) |
| Crash report at 720 × 460 pt | [Minimum](light-crash-minimum.png) | [Minimum](dark-crash-minimum.png) |
| Disconnect with retained output timestamp | | [Minimum](dark-stale-minimum.png) |
| High-volume capture at the desktop cap | [Normal](light-noisy.png) | |

A native WebView driver opened the production desktop over a real isolated daemon and CLI with executable integration fixtures. It confirmed source and stderr filtering, credential redaction, crash report detail and focus return to the report entry, and stale output followed by an empty snapshot after daemon reopen. At minimum size, crash facts and retained output share the scrollable pane. Manual VoiceOver remains open.

The bounded-load comparison samples Dashboard and visible Diagnostics in fresh GUI processes with the same daemon and 32 running fixture workers. Each worker emits a stdout and a stderr line with roughly 400 bytes of text four times per second. All 32 workers stayed running throughout. After navigation the native driver was disarmed. The sampling client queried `daemon.status` every half second. CPU is expressed as a percentage of one logical core. RSS is peak sampled resident memory. Worker, guardian and helper totals are outside these process measurements. The Dashboard-to-Diagnostics difference includes selecting a project.

[Initial cap data](measurements-initial-cap.json) · [Final cap data](measurements.json)
