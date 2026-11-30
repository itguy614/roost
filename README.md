# Roost PR #26 follow-up evidence

Source commit 14c8ad6c19e293c267c1d2f569f357664094ea05. The screenshots show the optimized, ad-hoc-signed Apple Silicon macOS 26.6.2 app on real disposable Laravel fixtures.

| Updated copy | Light | Dark |
| --- | --- | --- |
| Check PHP scope | [PNG](copy-light-scope.png) | [PNG](copy-dark-scope.png) |
| Trust guidance next to explicit executable | [PNG](copy-light-trusted-executable.png) | [PNG](copy-dark-trusted-executable.png) |
| PHP Info normal CLI configuration | [PNG](copy-light-php-info.png) | [PNG](copy-dark-php-info.png) |
| Discard draft and reload at 720 × 460 pt | [PNG](copy-light-discard-minimum.png) | [PNG](copy-dark-discard-minimum.png) |

The native interaction test created a concurrent revision, verified the draft remained visible and Save was disabled, then confirmed the discard action reloaded the saved name and restored input focus.

## Idle measurement

Two disposable Laravel projects shared one daemon with a running worker and scheduler and queue probes disabled. Dashboard and Settings ran for 40.059 and 40.064 seconds in separate fresh GUI instances in dark appearance. The navigation helper invalidated its timer before each eight-second settling period and produced no further replies. The GUI connected directly to the daemon. Neither PHP check nor benchmark IPC requests ran in the sample windows. Native screenshots were captured separately.

CPU is elapsed process CPU time as a percentage of one logical core. RSS is the peak of 41 samples per view. WebKit totals use the three newly launched WebKit processes associated with each GUI launch. [Measurement data](idle-results.json)
