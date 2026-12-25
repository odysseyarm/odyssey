//! Whether the pattern window would cover the wizard's own window.

use gpui::{App, DisplayId, Window};

use crate::components::screen_picker::{DesktopRect, MonitorInfo};

/// Where the window that runs the calibration is.
#[derive(Clone, Copy)]
pub(crate) struct HostWindow {
    area: DesktopRect,
    display: Option<DisplayId>,
}

impl HostWindow {
    pub(crate) fn of(window: &Window, cx: &App) -> Self {
        Self {
            area: DesktopRect::of_window(window),
            display: window.display(cx).map(|display| display.id()),
        }
    }

    /// Whether a fullscreen picture on `target` would cover (part of) this window. A window on
    /// the target display is covered outright. A window straddling displays is caught by overlap,
    /// unless the platform reports no window position (Wayland gives the origin), where only the
    /// display counts.
    pub(crate) fn covered_by(&self, target: &MonitorInfo) -> bool {
        self.display == Some(target.id)
            || (self.area.x, self.area.y) != (0, 0) && self.area.overlaps(&target.area())
    }
}
