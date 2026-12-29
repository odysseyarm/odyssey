//! Putting the main window away and bringing it back.
//!
//! GPUI can minimize a window but not hide it. On Windows a minimized window keeps
//! its taskbar button, so the window is hidden through Win32 instead and only the
//! tray icon stays. Elsewhere closing destroys the window and `shell` opens a new one.

use gpui::{Subscription, Window};

/// Puts the window away while the app keeps running in the tray.
#[cfg(windows)]
pub(crate) fn hide(window: &Window) {
    win32::show(window, false);
}

/// Shows the window if hidden, then brings it to the front.
pub(crate) fn raise(window: &Window) {
    #[cfg(windows)]
    win32::show(window, true);
    window.activate_window();
}

/// Keeps the title bar dark, like the window under it, while the result is held. GPUI sets it to
/// the system's appearance when the window opens and whenever that changes.
pub(crate) fn keep_title_bar_dark(window: &mut Window) -> Subscription {
    darken_title_bar(window);
    window.observe_window_appearance(|window, _| darken_title_bar(window))
}

#[cfg_attr(not(windows), expect(unused_variables, reason = "nothing to do"))]
fn darken_title_bar(window: &Window) {
    #[cfg(windows)]
    win32::darken_title_bar(window);
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 calls on the window's own handle")]
mod win32 {
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow};

    fn handle(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
            _ => None,
        }
    }

    pub(super) fn show(window: &Window, visible: bool) {
        let Some(handle) = handle(window) else {
            tracing::warn!("The main window has no native handle to show or hide");
            return;
        };
        // SAFETY: the handle belongs to this live GPUI window, and ShowWindow only
        // changes its visibility.
        unsafe { ShowWindow(handle, if visible { SW_SHOW } else { SW_HIDE }) };
    }

    pub(super) fn darken_title_bar(window: &Window) {
        let Some(handle) = handle(window) else {
            return;
        };
        let dark: windows_sys::core::BOOL = 1;
        // SAFETY: the handle belongs to this live GPUI window, and the attribute is a BOOL that
        // Windows reads during the call.
        let result = unsafe {
            DwmSetWindowAttribute(
                handle,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&raw const dark).cast(),
                size_of_val(&dark) as u32,
            )
        };
        if result < 0 {
            tracing::debug!("The title bar stays in the system's colors: {result:#x}");
        }
    }
}
