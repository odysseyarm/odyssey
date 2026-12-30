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

/// The key is in logical pixels, which are rounded. The size a person knows, and the shape that
/// calibration works with, come from the display's own pixels.
#[test]
fn a_scaled_display_has_the_resolution_and_shape_of_its_own_pixels() {
    for (width, height) in [(1920, 1080), (1707, 960), (2194, 1234)] {
        let mut scaled = monitor(None, 0, 0, width, height, true);
        scaled.physical = Some(DesktopRect {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        });
        assert_eq!(scaled.pixels(), (3840, 2160));
        assert_eq!(scaled.resolution(), "3840 × 2160");
        assert_eq!(scaled.aspect(), Some(16.0 / 9.0));
    }
    let unknown = monitor(None, 0, 0, 1920, 1080, true);
    assert_eq!(unknown.resolution(), "1920 × 1080");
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
