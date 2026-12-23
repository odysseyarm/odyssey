//! The attached displays, the one the user picked, and the keys that identify a display across
//! launches.

use std::rc::Rc;

use gpui::{
    App, Context, DisplayId, PlatformDisplay, Subscription, WindowBounds, WindowKind, WindowOptions,
};
use odyssey_hub_common::config::{self, MonitorKey};
use uuid::Uuid;

use super::monitor_layout::{MonitorInfo, resolve_selected};
use crate::runtime;
use crate::ui_state::UiStateWriter;

/// Identity of a display, from the logical bounds GPUI reports.
///
/// GPUI exposes neither a display's name nor its scale factor, so the key is in
/// logical pixels with no name. Physical pixels would need the scale of a window
/// already on that display, which would make the key change when a window
/// opens there. Callers that need physical pixels use their own window's scale.
pub(crate) fn monitor_key_of(display: &dyn PlatformDisplay) -> MonitorKey {
    let bounds = display.bounds();
    MonitorKey {
        name: None,
        x: bounds.origin.x.as_f32().round() as i32,
        y: bounds.origin.y.as_f32().round() as i32,
        width: bounds.size.width.as_f32().round().max(0.0) as u32,
        height: bounds.size.height.as_f32().round().max(0.0) as u32,
    }
}

/// The attached display that `key` identifies, if it is still attached.
pub(crate) fn display_for_key(key: &MonitorKey, cx: &App) -> Option<Rc<dyn PlatformDisplay>> {
    cx.displays()
        .into_iter()
        .find(|display| monitor_key_of(display.as_ref()) == *key)
}

/// The highest GDI display number tried when naming a display on Windows.
const MAX_GDI_DISPLAYS: u32 = 64;

/// The operating system's name for `display`, which game engines report too: the GDI device name
/// on Windows and the connector name under Wayland. `None` elsewhere, including X11, where GPUI
/// lists X screens and not monitors.
pub(crate) fn display_name(display: &dyn PlatformDisplay) -> Option<String> {
    let uuid = display.uuid().ok()?;
    if cfg!(windows) {
        let names = (1..=MAX_GDI_DISPLAYS).map(|number| format!(r"\\.\DISPLAY{number}"));
        name_hashed_as(uuid, names, gdi_bytes)
    } else if cfg!(target_os = "linux") {
        let names = std::fs::read_dir("/sys/class/drm")
            .ok()?
            .flatten()
            .filter_map(|entry| Some(connector(entry.file_name().to_str()?)?.to_owned()));
        name_hashed_as(uuid, names, |name| name.as_bytes().to_vec())
    } else {
        None
    }
}

/// Finds the name whose UUID is `uuid`. GPUI keeps a display's name only as that hash.
fn name_hashed_as(
    uuid: Uuid,
    names: impl IntoIterator<Item = String>,
    bytes: impl Fn(&str) -> Vec<u8>,
) -> Option<String> {
    names
        .into_iter()
        .find(|name| Uuid::new_v5(&Uuid::NAMESPACE_DNS, &bytes(name)) == uuid)
}

/// The bytes GPUI hashes on Windows: the 32 UTF-16 units of `MONITORINFOEXW::szDevice`,
/// big-endian.
fn gdi_bytes(name: &str) -> Vec<u8> {
    name.encode_utf16()
        .chain(std::iter::repeat(0))
        .take(32)
        .flat_map(u16::to_be_bytes)
        .collect()
}

/// The connector of a `/sys/class/drm` entry: `HDMI-A-1` for `card1-HDMI-A-1`.
fn connector(entry: &str) -> Option<&str> {
    Some(entry.strip_prefix("card")?.split_once('-')?.1)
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
    let primary = cx
        .primary_display()
        .map(|display| monitor_key_of(display.as_ref()));
    cx.displays()
        .iter()
        .map(|display| {
            let key = monitor_key_of(display.as_ref());
            let primary = primary.as_ref() == Some(&key);
            MonitorInfo { key, primary }
        })
        .collect()
}

/// The attached displays and the one the user picked, plus the app's ordered
/// persistence queue. Share it as an `Entity`.
pub(crate) struct MonitorSelection {
    monitors: Vec<MonitorInfo>,
    chosen: Option<MonitorKey>,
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
                if selection.chosen.is_none() && remembered.is_some() {
                    selection.chosen = remembered;
                    cx.notify();
                }
            });
        })
        .detach();

        Self {
            monitors: enumerate_monitors(cx),
            chosen: None,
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
        resolve_selected(&self.monitors, self.chosen.as_ref())
    }

    pub(crate) fn selected_key(&self) -> Option<MonitorKey> {
        Some(self.monitors.get(self.selected()?)?.key.clone())
    }

    /// The GPUI display of the selected monitor, for placing windows on it.
    pub(crate) fn selected_display(&self, cx: &App) -> Option<DisplayId> {
        Some(display_for_key(&self.selected_key()?, cx)?.id())
    }

    /// Selects the monitor at `index` and remembers it across launches.
    pub(crate) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(key) = self.monitors.get(index).map(|m| m.key.clone()) else {
            return;
        };
        self.chosen = Some(key.clone());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connector_name_is_recovered_from_its_uuid() {
        let names = [
            "card1",
            "renderD128",
            "version",
            "card1-DP-1",
            "card1-HDMI-A-1",
        ]
        .into_iter()
        .filter_map(|entry| Some(connector(entry)?.to_owned()));
        let uuid = Uuid::new_v5(&Uuid::NAMESPACE_DNS, b"HDMI-A-1");

        let name = name_hashed_as(uuid, names, |name| name.as_bytes().to_vec());

        assert_eq!(name.as_deref(), Some("HDMI-A-1"));
    }
}
