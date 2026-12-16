# Codex instructions for Roost

Read `SPEC.md` before planning or editing. Treat it as the product baseline; flag ambiguities rather than silently changing requirements.

## Engineering priorities
1. Safety and correctness of process supervision over UI polish.
2. Build testable vertical slices; avoid creating unused abstractions or fake implementations.
3. Use idiomatic Rust, small crates, explicit errors, typed domain models and structured tracing.
4. Keep daemon independent of Tauri; both GUI and CLI use versioned IPC.
5. Avoid shell commands for child process execution; use explicit argv and resolved PHP paths.
6. Never terminate unrelated processes; verify ownership and process start identity.
7. Separate desired state, observed state, and configuration. Make restart behavior deterministic.
8. No secrets in logs, IPC discovery payloads, or project config files.
9. Treat queue names discovered by static inspection as suggestions, never exhaustive truth.
10. Keep scope to queue workers and schedulers for v0.1; defer general-purpose command runners.

## Workflow
- Before a milestone, propose a short plan with changed files, risks and tests.
- Implement the smallest working slice, run formatting/lint/tests, and report results truthfully.
- Add tests for every state transition and failure path.
- Document public IPC messages and config schema when introducing them.
- Prefer real macOS verification for launchd, process groups, notifications and packaging; mark untested platform behavior explicitly.
- Do not commit generated artifacts, secrets or machine-local paths.
- When an integration API is undocumented, build a discovery spike rather than inventing behavior.

## Desktop UI/UX

- Load and apply both the [Roost UI/UX skill](.agents/skills/roost-ui-ux/SKILL.md) and the [Clean UI desktop design skill](.agents/skills/clean-ui-desktop-design/SKILL.md) before changing Vue components or layouts, navigation or screen hierarchy, CSS or theme tokens, dialogs, forms or controls, desktop interaction patterns, accessibility, native window or menu-bar behavior, or visually reviewing a desktop pull request.
- Use [the approved Roost v3 design reference](docs/ui/README.md). The Roost-specific skill takes precedence over general design preferences. The product specification and existing architecture, security, and process supervision requirements remain authoritative.
- For substantial new screens or layout changes, load both skills, review the approved references and installed component APIs, and define the primary user task and information hierarchy. Present light and dark concepts and obtain owner approval before production implementation. Implement with Clean UI and Roost theme tokens, run relevant engineering and accessibility checks, capture and inspect actual native screenshots, and submit the result for independent engineering and visual review. Routine changes within established patterns can proceed through implementation and verification without separate concept approval.
- Use the published `@itguy614/clean-ui` package as Roost's Vue component system. Register `createCleanUI()` at app startup and import `@itguy614/clean-ui/styles` there. Import named components and composables from the public package root.
- Prefer existing Clean UI components and documented props, slots, and tokens. Use native macOS UI where appropriate. Keep Roost tokens in `apps/desktop/src/theme/roost.css` and follow `docs/ui/README.md`.
- For a genuinely missing shared component, check the Clean UI documentation and existing issues, then propose a scoped [Clean UI issue](https://github.com/itguy614/clean-ui/issues) with the use case, accessibility needs and a minimal example. Keep Roost's theme local and avoid duplicating library components.

## Definition of done for each change
- Behavior works end to end or is explicitly marked incomplete.
- Automated tests added and passing where executable.
- No undocumented breaking config or IPC changes.
- Error states are visible to CLI and eventual GUI.
- README or architecture notes updated when relevant.

## Independent review communication

- Use the GitHub pull request discussion as the shared communication channel with the independent engineering/design reviewer. Read new PR comments and reviews before acting, and respond on the PR so the owner does not need to relay routine review feedback.
- Address routine corrections autonomously within the approved architecture and acceptance requirements. If a material architecture change or acceptance-budget change appears necessary, present the evidence and alternatives on the PR and wait for the repository owner; reviewer approval alone does not authorize that change.
- Keep implementation PRs in draft until requested evidence and review are complete. Only the repository owner can grant or revoke merge authorization; authorization may be per-PR or explicit conditional standing authorization for routine slices. Under conditional standing authorization, merge only the exact independently accepted head after all applicable mandatory automated, resource, and safety gates pass and all blocking findings are resolved. Explicitly nonblocking manual checks may remain tracked, but release gates are not waived. Material architecture or scope changes, significant visual departures, acceptance-budget or safety changes, and blocking exceptions require fresh owner approval. Follow any more restrictive current owner direction.
- After an implementation update, post a clearly labeled **Codex — ready for review** PR comment with the exact commit SHA, correction summary, verification results, evidence links, and outstanding blockers. Read and respond to subsequent reviewer feedback directly on the PR.
