//! The find bar of WebView2 (Ctrl+F).
//!
//! WebView2 shows its own find bar for Ctrl+F, so mdviewer has no search code. This
//! file tells the viewer when the find bar opens and closes, and closes it when the user
//! presses Escape in the page (see `viewer::FindBar`). It uses the WebView2 COM
//! interface and Windows window events directly (`unsafe`), because wry has no API for
//! them.
//!
//! WebView2 has no event for the find bar. Two sources tell the viewer about it:
//! - the find keys (Ctrl+F, F3), from the `AcceleratorKeyPressed` event;
//! - the find bar window itself, from a Windows event hook (`SetWinEventHook`): it
//!   shows when the window appears and disappears, also after Escape inside the find
//!   bar or a click on its X. This uses window details that Microsoft does not document
//!   (see [`is_find_bar_style`]). If they change, the hook finds nothing, and only the
//!   find keys are left.

use std::cell::RefCell;

use tao::platform::windows::WindowExtWindows;
use tao::window::Window;
use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, ICoreWebView2_28,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_F, VK_F3, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW, GW_OWNER,
    GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowThreadProcessId,
    OBJID_WINDOW, WINEVENT_OUTOFCONTEXT, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};
use windows_core::Interface;
use wry::{WebView, WebViewExtWindows};

/// A change of the find bar, from the window hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindBarChange {
    /// The find bar window appeared.
    Opened,
    /// The find bar window disappeared. `user_in_app` is true if the foreground window
    /// still belongs to mdviewer or to WebView2: then the page may get the focus back.
    /// It is false, for example, when the user went to another program.
    Closed {
        /// The user is still in mdviewer.
        user_in_app: bool,
    },
}

/// What the window hook needs. A `WINEVENTPROC` has no user data, so this is in a
/// thread-local variable. Windows calls an out-of-context hook on the thread that
/// installed it (the event loop thread), so the hook always finds it.
struct FindBarWatch {
    /// The mdviewer window, which owns the find bar window.
    owner: HWND,
    /// The process of WebView2, which makes the find bar window.
    browser_process: u32,
    /// The find bar window, after it appeared one time.
    find_bar: Option<HWND>,
    /// Tells the viewer about a change.
    on_change: Box<dyn Fn(FindBarChange)>,
}

thread_local! {
    /// The state of the window hook (see [`FindBarWatch`]).
    static WATCH: RefCell<Option<FindBarWatch>> = const { RefCell::new(None) };
}

/// Calls `on_change` when the find bar window appears or disappears.
///
/// Must be called on the event loop thread. The hook stays until mdviewer ends.
pub fn watch_find_bar(
    webview: &WebView,
    window: &Window,
    on_change: Box<dyn Fn(FindBarChange)>,
) -> windows_core::Result<()> {
    let mut browser_process = 0;
    // SAFETY: the web view is valid, and this runs on the UI thread.
    unsafe { webview.webview().BrowserProcessId(&mut browser_process)? };
    WATCH.with(|watch| {
        *watch.borrow_mut() = Some(FindBarWatch {
            owner: HWND(window.hwnd() as *mut _),
            browser_process,
            find_bar: None,
            on_change,
        });
    });
    // SAFETY: `on_window_event` has the signature of a `WINEVENTPROC`. With
    // `WINEVENT_OUTOFCONTEXT`, no module is needed, and Windows calls the function on
    // this thread. The range DESTROY..HIDE also includes SHOW.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_HIDE,
            None,
            Some(on_window_event),
            browser_process,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_invalid() {
        WATCH.with(|watch| watch.borrow_mut().take());
        return Err(windows_core::Error::from_thread());
    }
    Ok(())
}

/// The window hook: finds the find bar window among the windows of WebView2.
unsafe extern "system" fn on_window_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only events of whole windows, not of parts of a window.
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let change = WATCH.with(|watch| {
        let mut watch = watch.borrow_mut();
        let watch = watch.as_mut()?;
        let change = match event {
            EVENT_OBJECT_SHOW
                if watch.find_bar == Some(window) || is_find_bar(window, watch.owner) =>
            {
                watch.find_bar = Some(window);
                FindBarChange::Opened
            }
            EVENT_OBJECT_HIDE | EVENT_OBJECT_DESTROY if watch.find_bar == Some(window) => {
                if event == EVENT_OBJECT_DESTROY {
                    watch.find_bar = None;
                }
                FindBarChange::Closed {
                    user_in_app: foreground_is_ours(watch.browser_process),
                }
            }
            _ => return None,
        };
        (watch.on_change)(change);
        Some(change)
    });
    if let Some(change) = change {
        log::debug!("find bar: {change:?}");
    }
}

/// Whether a new window of WebView2 is the find bar: mdviewer owns it, and its style is
/// the style of the find bar (see [`is_find_bar_style`]).
fn is_find_bar(window: HWND, owner: HWND) -> bool {
    // SAFETY: both functions only read data of a window; an invalid handle gives an
    // error or 0.
    unsafe {
        let owned = GetWindow(window, GW_OWNER).is_ok_and(|found| found == owner);
        owned && is_find_bar_style(GetWindowLongW(window, GWL_EXSTYLE) as u32)
    }
}

/// Whether the extended window style is the style of the find bar.
///
/// Measured on 2026-12-15 (WebView2 Runtime of that date), at the moment the window
/// shows. All popups of WebView2 that mdviewer owns have the class `Chrome_WidgetWin_1`;
/// only the find bar is a tool window that is not topmost:
///
/// | Popup | Extended style |
/// |---|---|
/// | Find bar | `08200080` or `00200080`: tool window (no-activate only at first) |
/// | Context menu | `08200088`: no-activate, tool window, topmost |
/// | Dropdown list | `08200000`: no-activate |
/// | Tooltip | `08200028`: no-activate, transparent, topmost |
///
/// The no-activate style of the find bar is a race: Chromium removes it a moment after
/// the window shows, when it activates the find bar. Thus the rule does not use it.
/// Because the find bar is activated, it keeps the keyboard focus after it closes;
/// the viewer gives the focus back to the page.
fn is_find_bar_style(ex_style: u32) -> bool {
    ex_style & WS_EX_TOOLWINDOW.0 != 0 && ex_style & WS_EX_TOPMOST.0 == 0
}

/// Whether the foreground window belongs to mdviewer or to WebView2 (whose windows,
/// such as the find bar, have the foreground while they are active).
fn foreground_is_ours(browser_process: u32) -> bool {
    let mut process = 0;
    // SAFETY: both functions only read data; a null window gives process 0.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
    process != 0 && (process == browser_process || process == std::process::id())
}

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
    fn only_the_find_bar_has_its_window_style() {
        // The values measured on 2026-12-15 (see `is_find_bar_style`).
        assert!(is_find_bar_style(0x0020_0080)); // find bar, active
        assert!(is_find_bar_style(0x0820_0080)); // find bar, at the moment it shows
        assert!(!is_find_bar_style(0x0820_0088)); // context menu
        assert!(!is_find_bar_style(0x0820_0000)); // dropdown list
        assert!(!is_find_bar_style(0x0820_0028)); // tooltip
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
