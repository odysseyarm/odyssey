//! The attached displays, the one the user picked, and what is saved about them across launches.

use gpui::{
    App, Context, DisplayId, PlatformDisplay, Subscription, WindowBounds, WindowKind, WindowOptions,
};
use odyssey_hub_common::config::{self, MonitorKey};

use super::monitor_layout::{MonitorInfo, resolve_selected};
use super::platform;
use crate::runtime;
use crate::ui_state::UiStateWriter;

/// The place and size of a display, which saved settings are filed under.
///
/// GPUI exposes neither a display's name nor its scale factor, so the key is in
/// logical pixels with no name. Physical pixels would need the scale of a window
/// already on that display, which would make the key change when a window
/// opens there. Callers that need physical pixels use their own window's scale.
/// Two displays can share a key, so it does not tell attached displays apart.
fn monitor_key_of(display: &dyn PlatformDisplay) -> MonitorKey {
    let bounds = display.bounds();
    MonitorKey {
        name: None,
        x: bounds.origin.x.as_f32().round() as i32,
        y: bounds.origin.y.as_f32().round() as i32,
        width: bounds.size.width.as_f32().round().max(0.0) as u32,
        height: bounds.size.height.as_f32().round().max(0.0) as u32,
    }
}

pub(super) fn monitor_info(display: &dyn PlatformDisplay, primary: bool) -> MonitorInfo {
    let platform::SystemNames {
        os_name,
        identity,
        device_path,
        physical,
    } = platform::identify(display);
    MonitorInfo {
        id: display.id(),
        key: monitor_key_of(display),
        physical,
        primary,
        os_name,
        identity,
        device_path,
    }
}

/// Options for a borderless window covering `display`.
pub(crate) fn fullscreen_options(display: &dyn PlatformDisplay, kind: WindowKind) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Fullscreen(display.bounds())),
        titlebar: None,
        kind,
        display_id: Some(display.id()),
        ..WindowOptions::default()
    }
}

fn enumerate_monitors(cx: &App) -> Vec<MonitorInfo> {
    let primary = cx.primary_display().map(|display| display.id());
    cx.displays()
        .iter()
        .map(|display| monitor_info(display.as_ref(), primary == Some(display.id())))
        .collect()
}

/// The attached displays and the one the user picked, plus the app's ordered
/// persistence queue. Share it as an `Entity`.
pub(crate) struct MonitorSelection {
    monitors: Vec<MonitorInfo>,
    /// The display picked while it stays attached.
    chosen: Option<DisplayId>,
    /// Where the picked display was, which finds it again after a restart or reconnection.
    remembered: Option<MonitorKey>,
    writer: UiStateWriter,
    _displays: Option<Subscription>,
}
impl MonitorSelection {
    /// Tracks the attached displays (including hot-plug) and restores the
    /// display the user picked last time.
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let this = cx.weak_entity();
        let displays = cx.observe_displays(move |_, cx| {
            let _ = this.update(cx, Self::refresh);
        });

        let remembered =
            runtime::spawn(async { config::ui_state_async().await.into_value().selected_monitor });
        cx.spawn(async move |this, cx| {
            let remembered = match remembered.await {
                Ok(remembered) => remembered,
                Err(error) => {
                    tracing::warn!("Failed to load the remembered display: {error}");
                    return;
                }
            };
            let _ = this.update(cx, |selection, cx| {
                // A click that lands before the file loads wins over the stale value.
                if selection.remembered.is_none() && remembered.is_some() {
                    selection.remembered = remembered;
                    cx.notify();
                }
            });
        })
        .detach();

        Self {
            monitors: enumerate_monitors(cx),
            chosen: None,
            remembered: None,
            writer: cx.global::<UiStateWriter>().clone(),
            _displays: Some(displays),
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let latest = enumerate_monitors(cx);
        if self.monitors != latest {
            self.monitors = latest;
            cx.notify();
        }
    }

    pub(crate) fn monitors(&self) -> &[MonitorInfo] {
        &self.monitors
    }

    /// Index into [`Self::monitors`] of the selected monitor, if any are attached.
    pub(crate) fn selected(&self) -> Option<usize> {
        resolve_selected(&self.monitors, self.chosen, self.remembered.as_ref())
    }

    pub(crate) fn selected_monitor(&self) -> Option<&MonitorInfo> {
        self.monitors.get(self.selected()?)
    }

    /// The GPUI display of the selected monitor, for placing windows on it.
    pub(crate) fn selected_display(&self) -> Option<DisplayId> {
        Some(self.selected_monitor()?.id)
    }

    /// Selects the monitor at `index` and remembers it across launches.
    pub(crate) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(monitor) = self.monitors.get(index) else {
            return;
        };
        let key = monitor.key.clone();
        self.chosen = Some(monitor.id);
        self.remembered = Some(key.clone());
        cx.notify();

        // Queue at the click, before spawning a waiter. The shared writer
        // serializes edits and preserves fields changed by other views.
        let save = self
            .writer
            .update(move |state| state.selected_monitor = Some(key));
        cx.spawn(async move |_, _| {
            if let Err(error) = save.await {
                tracing::warn!("Failed to save UI state: {error:?}");
            }
        })
        .detach();
    }
}
