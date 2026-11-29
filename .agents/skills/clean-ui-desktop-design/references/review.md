# Independent visual review

Review actual screenshots against approved references and task hierarchy. Record viewport, appearance, build/commit, fixture and state. Inspect normal and minimum size in light and dark; verify no clipped actions, unintended horizontal scrolling, inaccessible modal footer or truncated critical state. Use browser automation for repeatable interaction tests when available, but verify native window behavior in the actual desktop app. Automated accessibility checks supplement, not replace, keyboard and screen-reader testing.

Check populated, empty, loading, stale/offline, failure, permission/read-only and pending states as applicable. Check long names and many rows. Verify visible actions and context-menu parity, keyboard navigation, focus restoration, cancel behavior, accessible names, contrast and reduced motion. Confirm that success toasts do not obscure actions and failures remain discoverable.

Return findings by severity: blocking (unsafe/misleading/inaccessible critical workflow), major (task hierarchy, discoverability or layout failure), minor (polish). Include screen, evidence, impact, targeted fix and regression test. Separate visual findings from engineering findings. State explicitly when screenshots or tests were unavailable. Never approve a new commit based only on evidence from an older commit.
