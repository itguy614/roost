# Screen patterns

These are design targets, not authorization to add backend features or change approved scope.

| Screen | Focal point | Supporting information and actions |
| --- | --- | --- |
| Dashboard | Project table, or actionable exception when present | Compact aggregate status, observed/desired counts, scheduler state, Add Project, group/project sidebar. No giant healthy banner. |
| Project Overview | Worker running/desired count and contextual lifecycle action | Scheduler status/actions, compact profile summary, PHP provider, watching and autostart. No repeated raw slot list. |
| Workers | Profile table | Saved capacity, observed count, connection and ordered queues, expandable instances, visible overflow and Add profile. Edit and scale deliberately; distinguish future settings from live changes. |
| Groups | Membership and group status | Full membership scope for confirmation; bounded observed rows; partial outcomes, shared watch ownership. |
| Settings | Selected preference pane | Aligned rows, General, Providers, Watching, Notifications, Startup, Advanced as implemented. Distinguish GUI login, daemon login and project autostart. |
| Logs/metrics | Filterable log stream | Adjacent metrics/crashes/history views, source and timestamps, bounded tail, stale and retention gaps. Do not compete with decorative charts. |
| Menu bar | Compact health and scoped actions | Open Roost, project actions, Advanced > Restart Daemon with confirmation, Quit UI only. |
| Onboarding | Current step and next action | Folder, discovery consent, setup, review, completion. Optional watching off by default, advanced worker settings collapsed, detect portable configuration without silently importing, explicit post-registration start. Follow issue #20 and current implementation plan. |

Use actual data and capabilities. Example labels: '3 of 3 workers running', 'No instances requested', 'Recovery blocked', 'Saved for next start', 'Checking daemon connection'. Unknown is not zero. Do not show PHP versions or aggregate counts unless authoritative data is available for the stated scope. At minimum width, preserve primary action and critical status; scroll secondary content rather than shrink text excessively.
