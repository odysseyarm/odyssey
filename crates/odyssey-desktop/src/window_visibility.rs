//! Putting the main window away and bringing it back.
//!
//! GPUI can minimize a window but not hide it. On Windows a minimized window keeps
//! its taskbar button, so the window is hidden through Win32 instead and only the
//! tray icon stays. Elsewhere closing destroys the window and `shell` opens a new one.

use gpui::Window;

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

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "ShowWindow is a Win32 call on the window's own handle"
)]
mod win32 {
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow};

    pub(super) fn show(window: &Window, visible: bool) {
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            tracing::warn!("The main window has no native handle to show or hide");
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return;
        };
        // SAFETY: the handle belongs to this live GPUI window, and ShowWindow only
        // changes its visibility.
        unsafe {
            ShowWindow(
                handle.hwnd.get() as _,
                if visible { SW_SHOW } else { SW_HIDE },
            )
        };
    }
}
