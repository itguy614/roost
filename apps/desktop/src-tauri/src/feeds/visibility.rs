use tauri::WebviewWindow;

pub(super) fn is_visible(window: &WebviewWindow) -> bool {
    window.is_visible().unwrap_or(false) && !window.is_minimized().unwrap_or(true)
}

#[cfg(target_os = "macos")]
pub(super) fn observe(window: &WebviewWindow) -> tauri::Result<()> {
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSApplicationDidHideNotification, NSApplicationDidUnhideNotification,
        NSWindowDidDeminiaturizeNotification, NSWindowDidMiniaturizeNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
    use std::ptr::NonNull;
    use tauri::Manager;

    let native = window.ns_window()?.cast::<AnyObject>();
    let center = NSNotificationCenter::defaultCenter();
    // Setup runs on the main thread. The center retains the four observers
    // for the main window's lifetime. AppKit delivers lifecycle events on
    // the main queue, independently of WebView execution or keyboard focus.
    unsafe {
        for (name, object, showing) in [
            (NSWindowDidMiniaturizeNotification, native.as_ref(), false),
            (NSWindowDidDeminiaturizeNotification, native.as_ref(), true),
            (NSApplicationDidHideNotification, None, false),
            (NSApplicationDidUnhideNotification, None, true),
        ] {
            let window = window.clone();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let bridge = window.state::<crate::Bridge>();
                bridge
                    .feeds
                    .set_visible(&window, showing && is_visible(&window));
            });
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                object,
                Some(&NSOperationQueue::mainQueue()),
                &block,
            );
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub(super) fn observe(_: &WebviewWindow) -> tauri::Result<()> {
    Ok(())
}
