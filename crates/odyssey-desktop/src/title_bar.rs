//! The title bar that the system draws.

use gpui::{Subscription, Window};

/// Keeps a title bar dark, like the window under it, while the result is held. GPUI sets it to
/// the system's appearance when the window opens and whenever that changes.
pub(crate) fn keep_dark(window: &mut Window) -> Subscription {
    darken(window);
    window.observe_window_appearance(|window, _| darken(window))
}

#[cfg_attr(not(windows), expect(unused_variables, reason = "nothing to do"))]
fn darken(window: &Window) {
    #[cfg(windows)]
    win32::darken(window);
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 calls on the window's own handle")]
mod win32 {
    use gpui::Window;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};

    fn handle(window: &Window) -> Option<HWND> {
        match HasWindowHandle::window_handle(window).ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
            _ => None,
        }
    }

    pub(super) fn darken(window: &Window) {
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
