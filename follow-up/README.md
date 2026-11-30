# PR #30 targeted follow-up

Captured from the optimized, ad-hoc-signed Apple Silicon macOS app at `59483283a7bc487d84ee83121ea3ac721b41cdb4`.

| State | Light | Dark |
| --- | --- | --- |
| Scheduler-only guidance with workers selected | [Normal window](light-horizon-guidance.png) | [720 × 460 pt](dark-horizon-guidance-minimum.png) |
| Typed PHP preparation failure after selecting scheduler only | [PNG](light-php-retry.png) | [PNG](dark-php-retry.png) |
| Scheduler start accepted after PHP becomes available | [PNG](light-scheduler-started.png) | [PNG](dark-scheduler-started.png) |
| Receipt warning before leaving after checking registration | | [720 × 460 pt](dark-receipt-exit-minimum.png) |

The fixture had Horizon declared in its Composer metadata, both services enabled, and a daemon with no System PHP executable on its path. In both appearances the driver deselected queue workers with a Space key event in the WebView. The first deliberate Start showed a typed PHP failure. Adding the test runtime to the same daemon's path let the second deliberate Start run the scheduler, with no workers spawned and no Horizon authorization. The runtime is an executable stand-in from the Rust integration suite.

The receipt scenario used a relay that withheld a real committed Finish response. After a fresh registration check, the minimum-window footer displayed the guidance alongside the exit and receipt buttons. The original receipt remained recoverable through Check receipt while the wizard stayed open. The relay observed one Finish.

The native driver supplied fixture URLs at the picker boundary. Manual picker selection, VoiceOver, and owner visual acceptance remain open.
