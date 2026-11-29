# Roost PR #25 native visual review

Captured from the optimized macOS bundle for implementation commit [aae72c4](https://github.com/itguy614/roost/commit/aae72c4) on Apple Silicon macOS 26.6.2. Captures use disposable test projects and the real daemon. The app window at minimum size is 720 × 460 points including native title bar, and each PNG is 1440 × 920 pixels.

| View | Capture |
| --- | --- |
| Workers | [Light](light-workers.png) · [Dark](dark-workers.png) |
| Edit profile | [Light](light-edit.png) · [Dark](dark-edit.png) |
| Scaling | [Live scale result](light-scale-up.png) · [Scale dialog](dark-scale.png) |
| Zero capacity | [Scaled to zero](light-zero.png) |
| Terminal recovery failure | [Failed recovery guidance](dark-terminal-recovery.png) |
| File-owned settings | [Read-only profile](dark-file-owned.png) |
| Lifecycle change during scaling | [Reopen required after Stop](dark-lifecycle-review.png) |
| Minimum window | [Light](light-minimum.png) · [Dark](dark-minimum.png) |
