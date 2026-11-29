---
name: clean-ui-desktop-design
description: Design, implement, and independently review polished desktop interfaces using @itguy614/clean-ui and Vue. Use before changing screens, navigation, tables, dialogs, forms, CSS, theme tokens, accessibility, or desktop interaction patterns, and when reviewing screenshots or UI pull requests. Establish task hierarchy before coding; favor native desktop conventions, restrained visual design, progressive disclosure, semantic status, and verified light/dark parity. Apply the host project's approved product design as the more specific visual reference.
---
# Clean UI desktop design

## Establish the design contract
Read repository AGENTS.md, product requirements, approved visual references, current theme, package lock and existing components. Inspect current rendered screens when possible. Consult [Clean UI documentation](https://itguy614.github.io/clean-ui/) and [Apple HIG](https://developer.apple.com/design/human-interface-guidelines/) for macOS projects. Verify actual installed component APIs; do not invent props or slots. Do not install another UI library or upgrade dependencies without approval.

## Workflow
1. Identify the user's primary task, focal information, primary action, secondary actions and failure states. Separate operational state from saved configuration.
2. For new screens or substantial layout changes, present a realistic concept at normal and minimum window sizes, including light and dark appearances. Obtain owner approval before production implementation. Routine changes within an approved pattern need no new design gate.
3. Implement with existing Clean UI components and centralized semantic tokens. Preserve existing typed data contracts and safety checks. If a contract is missing, propose it separately rather than fabricate state.
4. Run project lint, type checks and relevant interaction tests. Capture actual rendered screens; inspect them rather than merely generating screenshots. Use a separate reviewer when available. Read references/review.md for acceptance criteria.
5. Report changed screens, rationale, tests, screenshot links, unresolved issues and any deviations. Do not claim visual acceptance without inspecting pixels.

## Design rules
- One dominant task or focal point per screen. Use a persistent sidebar for navigation, contextual title/action area, and predictable content alignment.
- Prefer compact tables, aligned rows, section headings and separators to card grids. Avoid decorative gradients, glow, excessive badges and shadows. Use system typography and the existing spacing scale.
- Keep healthy status quiet; highlight actionable exceptions. Pair semantic color with text or an accessible icon label. Never use color alone.
- Use context menus as accelerators, with visible keyboard-accessible equivalents for important actions. Keep destructive actions separated and confirm scope and consequences.
- Use progressive disclosure: create/edit forms in a deliberate dialog or sheet, advanced fields collapsed, details expandable. Keep the default view focused on existing items.
- Distinguish saved values, requested changes, observed state and unavailable data. Never turn unknown into zero or label acknowledgement as completion.
- Use transient toasts for routine success, persistent scoped messages for actionable failures and uncertain outcomes. Keep long or partial results retrievable.
- Preserve keyboard focus on opening/closing dialogs, sensible tab order, accessible labels, reduced motion and contrast in both appearances. Test long names, scrolling, empty states and minimum size.

## Implementation boundaries
Prefer public named imports and existing project registration conventions. Use documented component slots and semantic theme tokens; avoid deep overrides of component internals. Keep feature-specific layout CSS local. Use native controls where appropriate. Report reusable library gaps upstream instead of building a parallel component system. Do not introduce new polling, expensive queries, or dependencies solely for visual decoration.
