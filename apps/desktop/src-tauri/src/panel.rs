//! Panels are created directly as non-activating NSPanel instances in native/appkit.m.
use objc2::{msg_send, runtime::AnyObject};
/// Show a panel and make it key WITHOUT activating Otto (the frontmost app
/// stays frontmost; its windows don't reshuffle), then give the webview
/// first-responder status so DOM focus takes keystrokes.
pub fn show_without_activation(win: &crate::native::WebviewWindow) {
    if let Ok(ptr) = win.ns_window() {
        let ns = ptr.cast::<AnyObject>();
        if !ns.is_null() {
            // SAFETY: live NSWindow/NSPanel on the main thread; both selectors
            // are plain `- (void)sel`.
            unsafe {
                let _: () = msg_send![ns, orderFrontRegardless];
                let _: () = msg_send![ns, makeKeyWindow];
            }
        }
    }
    // Webview focus = `makeFirstResponder:` only (wry) — no app activation,
    // unlike `WebviewWindow::set_focus`.
    let _ = win.webview().set_focus();
}
