# Roost PR 25 native screenshots

Source revision 8bf58a8df1e289937d7c02da809921582f1f4baf. The ad-hoc-signed Apple Silicon macOS 26.6.2 build ran against an isolated daemon with two disposable Laravel 13.43.0 projects, three Herd queue workers and one scheduler.

| View | Light | Dark |
| --- | --- | --- |
| Dashboard | [PNG](light-dashboard.png) | [PNG](dark-dashboard.png) |
| Project Overview | [PNG](light-overview.png) | [PNG](dark-overview.png) |
| Workers with expanded instance | [PNG](light-workers.png) | [PNG](dark-workers.png) |
| Profile overflow opened with Arrow Down | [PNG](light-context.png) | [PNG](dark-context.png) |
| Profile secondary-click menu | [PNG](light-right-click.png) | [PNG](dark-right-click.png) |
| Edit profile | [PNG](light-edit.png) | [PNG](dark-edit.png) |
| Create profile after queue discovery | [PNG](light-create.png) | [PNG](dark-create.png) |
| Dashboard at 720 × 460 pt | [PNG](light-dashboard-minimum.png) | [PNG](dark-dashboard-minimum.png) |
| Overview at 720 × 460 pt | [PNG](light-overview-minimum.png) | [PNG](dark-overview-minimum.png) |
| Workers at 720 × 460 pt | [PNG](light-workers-minimum.png) | [PNG](dark-workers-minimum.png) |
| Workers at 720 × 460 pt after vertical scroll | [PNG](light-workers-minimum-scrolled.png) | [PNG](dark-workers-minimum-scrolled.png) |

The native WebView interaction harness checked top alignment and matching top padding on Dashboard and Workers rows containing multiline content. It also opened the visible overflow with a keyboard event and triggered the contextual menu with a secondary-click event. Independent visual QA viewed the screenshots. Manual VoiceOver remains open.
