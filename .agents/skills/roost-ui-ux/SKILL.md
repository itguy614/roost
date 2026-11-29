---
name: roost-ui-ux
description: Design and review Roost, the macOS-first Laravel worker and scheduler supervisor. Use for every Roost desktop UI change, including dashboard, project and group detail, worker profiles, onboarding, logs, metrics, preferences, menu bar, notifications, dialogs, theme and interaction changes. Preserve the approved light-first native Mac developer-tool direction and daemon-owned lifecycle safety. Pair with clean-ui-desktop-design when available; use the core rules here even when that companion is unavailable.
---
# Roost UI/UX

## Source of truth
Read AGENTS.md, SPEC.md, docs/ui/README.md, relevant milestone plan and IPC contracts in the current checkout. The approved v3 visual direction supersedes older dark/violet concept drafts. Read references/screen-patterns.md for screen hierarchy and references/safety-review.md for interaction gates. Load clean-ui-desktop-design if installed. Use approved repository visual references; if missing, ask for them or label concepts as proposals. Do not treat illustrative data as implemented capability.

## Visual identity
Native macOS meets modern developer tooling. Light-first white/off-white surfaces, graphite text, restrained blue selection and actions; equivalent semantic dark appearance. System font, compact tables, aligned preference rows, modest spacing and subtle dividers. Colorful rooster app icon, monochrome menu-bar template. Keep healthy states quiet. Avoid generic AI dashboard styling, purple-on-black, gradients, glow, giant healthy banners, card soup and gratuitous badges. Use existing Clean UI and Roost theme tokens; do not hardcode a new palette or introduce a second library.

## Workflow
For substantial screens, define task, focal point, primary action, secondary actions, data requirements and exceptional states. Present light/dark concepts before production code and obtain owner approval. For routine changes use approved patterns without needless approval loops. Implement against typed IPC; keep backend prerequisites separately reviewable. Run relevant checks and capture native screenshots at normal and 720 x 460 pt minimum window sizes in both appearances. Inspect actual pixels and compare to approved hierarchy. Record commit, test results, fixture, limitations and screenshot links. Keep engineering and visual approval separate. Never merge without explicit owner approval.

## Product rules
- Make worker running/desired count and contextual Start or Stop the project focal point. Put Restart in accessible overflow when appropriate. Recovery may require both resume and stop/cleanup; explain why rather than hide a safe action.
- Distinguish saved capacity from active desired count and observed processes, including zero-capacity active supervision versus dormancy. Scheduler lifecycle is independent of workers. Never imply a saved setting has started a process.
- Put individual worker details in Workers, not repeated raw states on Overview. Use visible Add profile action and deliberate dialog; integrate queue discovery. Keep advanced settings collapsed where practical.
- Keep operational scheduler controls near scheduler status; distinguish saved enablement/configuration. Put temporary PHP overrides in launch workflow. Explain portable file ownership and disabled controls.
- Provide visible overflow equivalents for context menus. Preserve explicit scope and confirmation for broad or disruptive actions. Never silently authorize Horizon.
- Keep receipt recovery and errors persistent; use success toasts only for acknowledged routine outcomes, not inferred process completion.
- Preserve daemon independence when the GUI closes or quits. No direct SQLite, arbitrary shell or untyped RPC access from the frontend.
