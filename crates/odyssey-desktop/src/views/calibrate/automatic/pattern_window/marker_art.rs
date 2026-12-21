//! Draws one marker for the placement guide, turned to its place: the front with its aperture and
//! the edge number that faces the picture, or the back while the marker turns over.

use gpui::{AnyElement, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div, px};

use crate::theme::Palette;

// Rev2 enclosure lid, viewed from the front with edge 1 up. Dimensions are in millimeters.
const WIDTH: f64 = 56.0;
const HEIGHT: f64 = 41.0;
const APERTURE: [f64; 2] = [21.773, 13.5];
pub(super) const HEIGHT_RATIO: f32 = (HEIGHT / WIDTH) as f32;

fn aperture(turn: u8) -> [f64; 2] {
    let [x, y] = APERTURE;
    match turn {
        0 => [x, y],
        1 => [HEIGHT - y, x],
        2 => [WIDTH - x, HEIGHT - y],
        _ => [y, WIDTH - x],
    }
}

fn dimensions(turn: u8) -> [f64; 2] {
    if turn.is_multiple_of(2) {
        [WIDTH, HEIGHT]
    } else {
        [HEIGHT, WIDTH]
    }
}

/// Displacement in meters from the midpoint of the facing edge, including the bezel gap.
pub(super) fn led_offset(turn: u8, tick: [f64; 2], gap_m: f64) -> [f64; 2] {
    let size = dimensions(turn);
    let led = aperture(turn);
    [0, 1].map(|i| match tick[i] {
        0.0 => (led[i] - size[i]) * 0.001 - gap_m,
        1.0 => led[i] * 0.001 + gap_m,
        _ => (led[i] - size[i] / 2.0) * 0.001,
    })
}

pub(super) fn marker(turn: u8, edge: u8, width: f32, flip: f32, p: &Palette) -> AnyElement {
    let squeeze = (1.0 - 2.0 * flip).abs().max(0.05);
    let back = flip >= 0.5;
    let [dx, dy] = dimensions(turn);
    let [ax, ay] = aperture(turn);
    let (x, y) = ((ax / dx) as f32, (ay / dy) as f32);
    let w = width * (dx / WIDTH) as f32 * squeeze;
    let h = width * (dy / WIDTH) as f32;
    let mut marker = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .w(px(w))
        .h(px(h))
        .rounded(px(width * 0.1))
        .bg(p.surface_alt)
        .border_1()
        .border_color(p.line_strong);

    if !back {
        marker = marker.child(
            div()
                .absolute()
                .left(px(w * x - width * 0.13 * squeeze))
                .top(px(h * y - width * 0.13))
                .w(px(width * 0.26 * squeeze))
                .h(px(width * 0.26))
                .rounded(px(width * 0.13))
                .bg(p.canvas)
                .border(px(width * 0.025))
                .border_color(p.accent),
        );
    }
    for number in 1..=4_u8 {
        if !back && number != edge {
            continue;
        }
        let highlighted = number == edge;
        let side = (number - 1 + turn) % 4;
        let side = if back { (4 - side) % 4 } else { side };
        let label = if back { width * 0.20 } else { 24.0 };
        let inset = if back { 0.0 } else { -label - 17.0 };
        let (x, y) = match side {
            0 => ((w - label) / 2.0, inset),
            1 => (w - label - 2.0 - inset, (h - label) / 2.0),
            2 => ((w - label) / 2.0, h - label - 2.0 - inset),
            _ => (inset, (h - label) / 2.0),
        };
        marker = marker.child(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .size(px(label))
                .rounded_full()
                .bg(if highlighted { p.accent } else { p.surface_alt })
                .opacity(squeeze)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(label * 0.7))
                .font_weight(FontWeight::BOLD)
                .text_color(if highlighted { p.on_accent } else { p.fg_muted })
                .child(["1", "2", "3", "4"][usize::from(number - 1)]),
        );
    }

    marker.into_any_element()
}
