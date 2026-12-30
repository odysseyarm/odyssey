//! The picker's diagram geometry: which monitor starts selected, each tile's place and size, and
//! how much text fits on a tile.

use gpui::{DisplayId, Window};
use odyssey_common::ScreenId;
use odyssey_hub_common::config::{MonitorKey, MonitorScreen};

/// Where something is on the desktop, in the one unit that every display shares: physical pixels
/// on Windows, where each display has its own scale, and logical pixels elsewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesktopRect {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) width: i64,
    pub(crate) height: i64,
}

impl DesktopRect {
    /// Where `window` is. The position is zero where the system doesn't tell it, as on Wayland.
    pub(crate) fn of_window(window: &Window) -> Self {
        let scale = if cfg!(windows) {
            window.scale_factor()
        } else {
            1.0
        };
        let bounds = window.bounds();
        let shared = |length: gpui::Pixels| (f32::from(length) * scale).round() as i64;
        Self {
            x: shared(bounds.origin.x),
            y: shared(bounds.origin.y),
            width: shared(bounds.size.width),
            height: shared(bounds.size.height),
        }
    }

    /// Whether the two share any area. Touching edges do not count.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

/// What the picker knows about one monitor.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MonitorInfo {
    /// Which attached display this is. It does not outlive the display's connection.
    pub(crate) id: DisplayId,
    pub(crate) key: MonitorKey,
    /// Where the display is, when the key can't be compared between displays: on Windows its
    /// position is divided by the display's own scale.
    pub(crate) physical: Option<DesktopRect>,
    pub(crate) primary: bool,
    /// The operating system's name, which game engines report too.
    pub(crate) os_name: Option<String>,
    /// What stays with the monitor when it moves or reconnects.
    pub(crate) identity: Option<String>,
    /// The Windows device path, which tells apart monitors that share an identity.
    pub(crate) device_path: Option<String>,
}

impl MonitorInfo {
    pub(crate) fn area(&self) -> DesktopRect {
        self.physical.unwrap_or(DesktopRect {
            x: self.key.x.into(),
            y: self.key.y.into(),
            width: self.key.width.into(),
            height: self.key.height.into(),
        })
    }

    /// The key's name, or "Display" when it has none. GPUI does not report display names, so
    /// a key's name is usually empty.
    pub(crate) fn display_name(&self) -> &str {
        self.key.name.as_deref().unwrap_or("Display")
    }

    /// Width and height in the display's own pixels, or in logical pixels where the system tells
    /// only those. The key is always in logical pixels: a 4K display at 200 % is 1920 × 1080 there.
    pub(crate) fn pixels(&self) -> (u32, u32) {
        self.physical
            .and_then(|area| Some((area.width.try_into().ok()?, area.height.try_into().ok()?)))
            .unwrap_or((self.key.width, self.key.height))
    }

    pub(crate) fn resolution(&self) -> String {
        let (width, height) = self.pixels();
        format!("{width} × {height}")
    }

    /// Width by height, unless the display reports no height.
    pub(crate) fn aspect(&self) -> Option<f64> {
        let (width, height) = self.pixels();
        (height > 0).then(|| f64::from(width) / f64::from(height))
    }

    /// Whether `other` is the same display at the same resolution and scale, so that a logical
    /// pixel has the same size on both.
    pub(crate) fn same_pixels(&self, other: &Self) -> bool {
        self.id == other.id
            && (self.key.width, self.key.height) == (other.key.width, other.key.height)
    }

    /// The saved link from this display to screen `screen_id`.
    pub(crate) fn link(&self, screen_id: ScreenId) -> MonitorScreen {
        MonitorScreen {
            monitor: self.key.clone(),
            screen_id,
            display: self.os_name.clone(),
            identity: self.identity.clone(),
            device_path: self.device_path.clone(),
        }
    }
}

/// Index of the monitor to show as selected: the chosen one while it is attached, otherwise one
/// where the remembered one was, otherwise the primary monitor, otherwise the first.
pub(super) fn resolve_selected(
    monitors: &[MonitorInfo],
    chosen: Option<DisplayId>,
    remembered: Option<&MonitorKey>,
) -> Option<usize> {
    chosen
        .and_then(|id| monitors.iter().position(|m| m.id == id))
        .or_else(|| remembered.and_then(|key| monitors.iter().position(|m| &m.key == key)))
        .or_else(|| monitors.iter().position(|m| m.primary))
        .or(if monitors.is_empty() { None } else { Some(0) })
}

/// A monitor's rectangle in the diagram, in diagram pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Tile {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layout {
    pub(super) width: f64,
    pub(super) height: f64,
    pub(super) tiles: Vec<Tile>,
}

/// Scales the monitors' rectangles to fit `max_w` × `max_h`, preserving the arrangement.
///
/// Positions may be negative (a monitor left of or above the primary), so the layout is
/// relative to the bounding box's corner. The scale never exceeds 1 so a tiny virtual desktop is
/// not blown up.
pub(super) fn layout(monitors: &[MonitorInfo], max_w: f64, max_h: f64) -> Option<Layout> {
    if monitors.is_empty() {
        return None;
    }

    // A zero-sized monitor would collapse its tile and could zero the bounding
    // box, so every extent is at least one pixel.
    let rects: Vec<(i64, i64, i64, i64)> = monitors
        .iter()
        .map(|m| {
            let area = m.area();
            (area.x, area.y, area.width.max(1), area.height.max(1))
        })
        .collect();

    let min_x = rects.iter().map(|r| r.0).min()?;
    let min_y = rects.iter().map(|r| r.1).min()?;
    let max_x = rects.iter().map(|r| r.0 + r.2).max()?;
    let max_y = rects.iter().map(|r| r.1 + r.3).max()?;
    let span_w = (max_x - min_x) as f64;
    let span_h = (max_y - min_y) as f64;

    let scale = (max_w / span_w).min(max_h / span_h).min(1.0);
    let mut tiles: Vec<Tile> = rects
        .iter()
        .map(|&(x, y, w, h)| Tile {
            x: (x - min_x) as f64 * scale,
            y: (y - min_y) as f64 * scale,
            w: w as f64 * scale,
            h: h as f64 * scale,
        })
        .collect();
    // Displays that report the same position are fanned out, so that each can be clicked.
    let mut fan = 0.0_f64;
    for (index, tile) in tiles.iter_mut().enumerate() {
        let beneath = rects[..index]
            .iter()
            .filter(|rect| (rect.0, rect.1) == (rects[index].0, rects[index].1))
            .count();
        let offset = beneath as f64 * FAN_STEP;
        tile.x += offset;
        tile.y += offset;
        fan = fan.max(offset);
    }
    Some(Layout {
        width: span_w * scale + fan,
        height: span_h * scale + fan,
        tiles,
    })
}

/// How far a tile is moved off one in the same place, in diagram pixels.
const FAN_STEP: f64 = 14.0;

/// How much a tile can say about its monitor before the text overflows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Detail {
    /// Number only.
    Minimal,
    /// Number and resolution.
    Compact,
    /// Number, name and resolution.
    Named,
    /// Number, name, resolution and the primary tag.
    Full,
}

/// The height thresholds add up the stacked text rows (badge 24 px, name
/// 16 px, resolution 14 px, tag 16 px) plus the tile's border and padding.
pub(super) fn detail_for(tile: &Tile) -> Detail {
    if tile.w >= 120.0 && tile.h >= 92.0 {
        Detail::Full
    } else if tile.w >= 110.0 && tile.h >= 72.0 {
        Detail::Named
    } else if tile.w >= 72.0 && tile.h >= 52.0 {
        Detail::Compact
    } else {
        Detail::Minimal
    }
}

#[cfg(test)]
mod tests;
