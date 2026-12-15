//! WebView2 options.

use wry::{Theme, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::settings::ThemeChoice;

/// The origin of all pages. With `with_https_scheme(true)`, WebView2 shows the
/// `mdviewer://` protocol as `https://mdviewer.localhost` (see `configure_webview`).
///
/// The `https` form is a "secure context", so that the page can use all browser
/// features, and the request filter can tell the page from all other addresses.
pub const ORIGIN: &str = "https://mdviewer.localhost";

/// WebView2 browser arguments.
///
/// - Memory (measured: 164 MB to 94 MB): `--disable-gpu`, `--disable-gpu-compositing`,
///   `--renderer-process-limit=1`, `--disable-extensions`.
/// - Security: `--auth-server-allowlist` with a name that does not exist. Without it,
///   WebView2 sends the Windows login (NTLM/Negotiate) automatically to intranet image
///   servers (proved by experiment on 2026-11-06).
/// - The `--disable-features` part replaces the default of wry, so it must stay.
const BROWSER_ARGS: &str = "--disable-gpu --disable-gpu-compositing --renderer-process-limit=1 \
                            --disable-extensions \
                            --auth-server-allowlist=mdviewer.invalid \
                            --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// Adds the WebView2 options to the builder: the browser arguments, the `https` form
/// of the page address ([`ORIGIN`]), and the theme of the browser parts
/// (see [`set_browser_theme`]).
pub fn configure_webview(builder: WebViewBuilder<'_>, theme: ThemeChoice) -> WebViewBuilder<'_> {
    builder
        .with_additional_browser_args(BROWSER_ARGS)
        .with_https_scheme(true)
        .with_theme(browser_theme(theme))
}

/// Gives the theme to the parts that the browser draws itself: the find bar (Ctrl+F),
/// the scroll bars and the open dropdown lists. The page itself uses `data-theme`.
///
/// This is the WebView2 `PreferredColorScheme` setting. It does not change the page in
/// InPrivate mode (tested 2026-11-06), but it changes the find bar (tested 2026-12-15:
/// without it, the find bar stays light on a dark page).
pub fn set_browser_theme(webview: &WebView, theme: ThemeChoice) -> wry::Result<()> {
    webview.set_theme(browser_theme(theme))
}

/// The WebView2 theme for a choice. `Auto` follows Windows, as the page does.
fn browser_theme(theme: ThemeChoice) -> Theme {
    match theme {
        ThemeChoice::Auto => Theme::Auto,
        ThemeChoice::Light => Theme::Light,
        ThemeChoice::Dark => Theme::Dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_args_block_automatic_windows_login() {
        assert!(BROWSER_ARGS.contains("--auth-server-allowlist=mdviewer.invalid"));
        // `.invalid` is a reserved name that never exists (RFC 2606).
        assert!(
            BROWSER_ARGS.contains("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection")
        );
    }

    #[test]
    fn the_browser_parts_get_the_theme_of_the_page() {
        // `wry::Theme` has no `PartialEq`, so the test uses `matches!`.
        assert!(matches!(browser_theme(ThemeChoice::Auto), Theme::Auto));
        assert!(matches!(browser_theme(ThemeChoice::Light), Theme::Light));
        assert!(matches!(browser_theme(ThemeChoice::Dark), Theme::Dark));
    }

    #[test]
    fn wry_maps_the_protocol_to_the_origin() {
        // wry changes `<protocol>://` to `https://<protocol>.` on Windows.
        assert_eq!(
            format!("https://{}.localhost", crate::viewer::PROTOCOL),
            ORIGIN
        );
    }
}
