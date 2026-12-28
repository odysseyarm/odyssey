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

    pub(crate) fn resolution(&self) -> String {
        format!("{} × {}", self.key.width, self.key.height)
    }

    /// Width by height, unless the display reports no height.
    pub(crate) fn aspect(&self) -> Option<f64> {
        let key = &self.key;
        (key.height > 0).then(|| f64::from(key.width) / f64::from(key.height))
    }

    /// Whether `other` is the same display at the same resolution, so that a pixel has the same
    /// size on both.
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
mod tests {
    use super::*;

    fn monitor(
        name: Option<&str>,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        primary: bool,
    ) -> MonitorInfo {
        MonitorInfo {
            id: DisplayId::new(0),
            key: MonitorKey {
                name: name.map(str::to_string),
                x,
                y,
                width,
                height,
            },
            physical: None,
            primary,
            os_name: None,
            identity: None,
            device_path: None,
        }
    }

    fn assert_close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[test]
    fn identical_monitors_get_distinct_keys_by_position() {
        let left = monitor(Some("DELL U2723QE"), 0, 0, 2560, 1440, true);
        let right = monitor(Some("DELL U2723QE"), 2560, 0, 2560, 1440, false);
        assert_ne!(left.key, right.key);

        let monitors = [left, right.clone()];
        assert_eq!(resolve_selected(&monitors, None, Some(&right.key)), Some(1));
    }

    #[test]
    fn remembered_monitor_wins_over_primary() {
        let monitors = [
            monitor(Some("A"), 0, 0, 1920, 1080, true),
            monitor(Some("B"), 1920, 0, 1920, 1080, false),
        ];
        assert_eq!(
            resolve_selected(&monitors, None, Some(&monitors[1].key)),
            Some(1)
        );
    }

    #[test]
    fn missing_remembered_monitor_falls_back_to_primary() {
        let monitors = [
            monitor(Some("A"), -1920, 0, 1920, 1080, false),
            monitor(Some("B"), 0, 0, 1920, 1080, true),
        ];
        let gone = monitor(Some("C"), 1920, 0, 1920, 1080, false).key;
        assert_eq!(resolve_selected(&monitors, None, Some(&gone)), Some(1));
        assert_eq!(resolve_selected(&monitors, None, None), Some(1));
    }

    #[test]
    fn a_moved_monitor_is_not_the_remembered_one() {
        let monitors = [
            monitor(Some("A"), 0, 0, 1920, 1080, true),
            monitor(Some("B"), 0, -1080, 1920, 1080, false),
        ];
        let before_rearranging = monitor(Some("B"), 1920, 0, 1920, 1080, false).key;
        assert_eq!(
            resolve_selected(&monitors, None, Some(&before_rearranging)),
            Some(0)
        );
    }

    #[test]
    fn without_a_primary_the_first_monitor_is_selected() {
        let monitors = [
            monitor(None, 0, 0, 1920, 1080, false),
            monitor(None, 1920, 0, 1920, 1080, false),
        ];
        assert_eq!(resolve_selected(&monitors, None, None), Some(0));
        assert_eq!(resolve_selected(&[], None, None), None);
    }

    #[test]
    fn the_chosen_display_stays_selected_among_displays_in_one_place() {
        let mut monitors = [
            monitor(None, 0, 0, 1920, 1080, true),
            monitor(None, 0, 0, 1920, 1080, false),
        ];
        monitors[1].id = DisplayId::new(1);
        let chosen = resolve_selected(&monitors, Some(DisplayId::new(1)), Some(&monitors[1].key));
        assert_eq!(chosen, Some(1));
    }

    #[test]
    fn layout_fits_width_and_preserves_arrangement() {
        // Two 1920×1080 side by side: 3840×1080, width-limited.
        let monitors = [
            monitor(None, 0, 0, 1920, 1080, true),
            monitor(None, 1920, 0, 1920, 1080, false),
        ];
        let l = layout(&monitors, 384.0, 200.0).unwrap();
        assert_close(l.width, 384.0);
        assert_close(l.height, 108.0);
        assert_eq!(
            l.tiles[0],
            Tile {
                x: 0.0,
                y: 0.0,
                w: 192.0,
                h: 108.0
            }
        );
        assert_eq!(
            l.tiles[1],
            Tile {
                x: 192.0,
                y: 0.0,
                w: 192.0,
                h: 108.0
            }
        );
    }

    /// A Full HD monitor beside a 4K TV, which Windows shows at 300 %. Divided by its own scale,
    /// the TV would lie at x = 640, on top of the monitor.
    #[test]
    fn displays_with_different_scales_lie_side_by_side() {
        let mut monitors = [
            monitor(None, 0, 0, 1920, 1080, true),
            monitor(None, 640, 0, 1280, 720, false),
        ];
        let area = |x, width, height| DesktopRect {
            x,
            y: 0,
            width,
            height,
        };
        monitors[0].physical = Some(area(0, 1920, 1080));
        monitors[1].physical = Some(area(1920, 3840, 2160));

        let l = layout(&monitors, 576.0, 400.0).unwrap();

        assert_close(l.tiles[0].x + l.tiles[0].w, l.tiles[1].x);
        assert_close(l.tiles[1].w, 384.0);
        let window = area(410, 1100, 760);
        assert!(window.overlaps(&monitors[0].area()));
        assert!(!window.overlaps(&monitors[1].area()));
    }

    #[test]
    fn touching_edges_do_not_overlap() {
        let rect = |x, y, width, height| DesktopRect {
            x,
            y,
            width,
            height,
        };
        assert!(rect(100, 100, 900, 700).overlaps(&rect(0, 0, 2560, 1440)));
        // A window across two monitors overlaps both.
        let window = rect(2400, 200, 800, 600);
        assert!(window.overlaps(&rect(0, 0, 2560, 1440)));
        assert!(window.overlaps(&rect(2560, 0, 1920, 1080)));
        // Monitors to the left or above are at negative coordinates.
        assert!(!rect(100, 100, 900, 700).overlaps(&rect(-1920, 0, 1920, 1080)));
        assert!(!rect(2560, 0, 900, 700).overlaps(&rect(0, 0, 2560, 1440)));
    }

    #[test]
    fn layout_fits_height_for_stacked_monitors() {
        // 1080×1920 portrait on top of another: 1080×3840, height-limited.
        let monitors = [
            monitor(None, 0, 0, 1080, 1920, true),
            monitor(None, 0, 1920, 1080, 1920, false),
        ];
        let l = layout(&monitors, 400.0, 192.0).unwrap();
        assert_close(l.height, 192.0);
        assert_close(l.width, 54.0);
        assert_close(l.tiles[1].y, 96.0);
    }

    #[test]
    fn layout_handles_negative_and_offset_positions() {
        // A monitor left of and above the primary, and a taller one offset down.
        let monitors = [
            monitor(None, -1000, -500, 1000, 500, false),
            monitor(None, 0, 0, 1000, 1000, true),
            monitor(None, 1000, 250, 1000, 1000, false),
        ];
        let l = layout(&monitors, 1.0e6, 1.0e6).unwrap();
        // The scale is capped at 1, so tiles are in the keys' own pixels, relative
        // to the bounding box's top-left corner at (-1000, -500).
        assert_close(l.width, 3000.0);
        assert_close(l.height, 1750.0);
        assert_eq!(
            l.tiles[0],
            Tile {
                x: 0.0,
                y: 0.0,
                w: 1000.0,
                h: 500.0
            }
        );
        assert_eq!(
            l.tiles[1],
            Tile {
                x: 1000.0,
                y: 500.0,
                w: 1000.0,
                h: 1000.0
            }
        );
        assert_eq!(
            l.tiles[2],
            Tile {
                x: 2000.0,
                y: 750.0,
                w: 1000.0,
                h: 1000.0
            }
        );
    }

    #[test]
    fn displays_that_report_one_place_each_keep_a_part_to_click() {
        let monitors = [
            monitor(None, 0, 0, 1920, 1080, true),
            monitor(None, 0, 0, 1920, 1080, false),
        ];
        let l = layout(&monitors, 192.0, 200.0).unwrap();
        assert_close(l.tiles[1].x - l.tiles[0].x, FAN_STEP);
        assert_close(l.tiles[1].y - l.tiles[0].y, FAN_STEP);
        assert_close(l.width, 192.0 + FAN_STEP);
        assert_close(l.height, 108.0 + FAN_STEP);
    }

    #[test]
    fn layout_never_upscales_and_tolerates_empty_or_degenerate_monitors() {
        assert_eq!(layout(&[], 400.0, 200.0), None);

        let tiny = [monitor(None, 0, 0, 100, 50, true)];
        let l = layout(&tiny, 400.0, 200.0).unwrap();
        assert_close(l.width, 100.0);

        let zero = [monitor(None, 0, 0, 0, 0, true)];
        let l = layout(&zero, 400.0, 200.0).unwrap();
        assert!(l.width > 0.0 && l.height > 0.0);
    }

    #[test]
    fn detail_shrinks_with_tile_size() {
        let tile = |w, h| Tile {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        assert_eq!(detail_for(&tile(356.0, 200.0)), Detail::Full);
        assert_eq!(detail_for(&tile(130.0, 80.0)), Detail::Named);
        assert_eq!(detail_for(&tile(100.0, 56.0)), Detail::Compact);
        assert_eq!(detail_for(&tile(60.0, 34.0)), Detail::Minimal);
        // A wide strip too short for any text beside the number.
        assert_eq!(detail_for(&tile(300.0, 30.0)), Detail::Minimal);
    }
}
