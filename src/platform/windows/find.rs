//! The find bar of WebView2 (Ctrl+F).
//!
//! WebView2 shows its own find bar for Ctrl+F, so mdviewer has no search code. This
//! file only tells the viewer when a find key is pressed, and closes the find bar when
//! the user presses Escape in the page (see `viewer::FindBar`). It uses the WebView2
//! COM interface directly (`unsafe`), because wry has no API for it.

use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, ICoreWebView2_28,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_F, VK_F3, VK_SHIFT};
use windows_core::Interface;
use wry::{WebView, WebViewExtWindows};

/// Calls `on_find` each time the user presses a key that opens the find bar.
///
/// The page script cannot do this: the browser sometimes handles Ctrl+F before the page
/// gets the key (tested 2026-12-15: in 1 of 4 runs, the page saw no Ctrl+F). The
/// `AcceleratorKeyPressed` event of the controller comes before the browser handles the
/// key. The handler does not mark the key as handled, so the browser still opens its
/// find bar.
pub fn watch_find_keys(webview: &WebView, on_find: Box<dyn Fn()>) -> windows_core::Result<()> {
    let controller = webview.controller();
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        let mut key = 0;
        // SAFETY: `args` is valid during this call, which WebView2 makes on the UI
        // thread. `GetKeyState` only reads the key state of this thread.
        let (ctrl, shift) = unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            (
                GetKeyState(i32::from(VK_CONTROL.0)) < 0,
                GetKeyState(i32::from(VK_SHIFT.0)) < 0,
            )
        };
        // Only a key press: not the release, and not Alt combinations (a "system" key).
        if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && is_find_key(key, ctrl, shift) {
            on_find();
        }
        Ok(())
    }));
    let mut token = 0;
    // SAFETY: `controller` is the valid controller of this web view; the handler lives
    // as long as the controller.
    unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
}

/// Whether a key press opens the find bar of WebView2: Ctrl+F, F3 or Shift+F3
/// (`virtual_key` is a Windows virtual-key code). Alt is already excluded by the caller.
fn is_find_key(virtual_key: u32, ctrl: bool, shift: bool) -> bool {
    if virtual_key == u32::from(VK_F.0) {
        ctrl && !shift
    } else if virtual_key == u32::from(VK_F3.0) {
        !ctrl
    } else {
        false
    }
}

/// Closes the find bar. Nothing happens if it is not open.
///
/// `ICoreWebView2Find::Stop` also closes the find bar that Ctrl+F opened, although
/// that find bar was not started with the Find API (tested 2026-12-15). An older
/// WebView2 Runtime without the Find API gives an error; then the find bar stays open.
pub fn close_find_bar(webview: &WebView) -> windows_core::Result<()> {
    let core = webview.webview();
    // SAFETY: `core` is a valid COM object of this web view, and this function runs on
    // the UI thread (the event loop), as WebView2 requires.
    unsafe { core.cast::<ICoreWebView2_28>()?.Find()?.Stop() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_f_f3_and_shift_f3_open_the_find_bar() {
        let f = u32::from(b'F');
        let f3 = 0x72;
        assert!(is_find_key(f, true, false));
        assert!(is_find_key(f3, false, false));
        assert!(is_find_key(f3, false, true));
    }

    #[test]
    fn other_keys_do_not_open_the_find_bar() {
        let f = u32::from(b'F');
        assert!(!is_find_key(f, false, false)); // only F: the page gets a letter
        assert!(!is_find_key(f, true, true)); // Ctrl+Shift+F
        assert!(!is_find_key(0x72, true, false)); // Ctrl+F3
        assert!(!is_find_key(u32::from(b'O'), true, false)); // Ctrl+O
        assert!(!is_find_key(0x1B, false, false)); // Escape
    }
}
