//! The target of the zero window, and the mark that shows where the tracker aims.
//!
//! The target has no color, so the aim is the only colored thing on it. Its paper is bright, so
//! that dark iron sights stand out against it, and its center is dark for a red dot sight.

use gpui::{
    AnyElement, Div, IntoElement as _, ParentElement as _, Rgba, Styled as _, div, px, relative,
};

use crate::theme::{PALETTE, TARGET};

/// The largest target, about 25 cm on a computer's display.
const MAX_DIAMETER: f32 = 960.0;
/// The part of the window's width and height the target may take, clear of the controls.
const MAX_PART: [f32; 2] = [0.38, 0.8];
/// The rings on the paper, as parts of the target's diameter.
const RINGS: [f32; 2] = [0.74, 0.48];
const BULL: f32 = 0.22;
const CENTER: f32 = 0.03;
/// How far the lines on the paper reach in from its edge, as a part of the diameter.
const LINE: f32 = 0.26;
const LINE_WIDTH: f32 = 2.0;

/// The aim is a dot with a tick on each side, clear of the target's center: lined up, the center
/// shows between the ticks.
const AIM_DOT: f32 = 6.0;
const AIM_TICK: [f32; 2] = [14.0, 4.0];
/// From the aim to the near end of each tick.
const AIM_GAP: f32 = 17.0;
/// The dark edge that keeps the aim visible on the bright paper.
const AIM_EDGE: f32 = 2.0;

/// The diameter of the target in a window of this size. It is even, so that the center falls
/// between two pixels like the window's.
pub(super) fn diameter([width, height]: [f32; 2]) -> f32 {
    let largest = (width * MAX_PART[0])
        .min(height * MAX_PART[1])
        .min(MAX_DIAMETER);
    even(largest)
}

fn even(length: f32) -> f32 {
    (length / 2.0).round() * 2.0
}

/// A box of this size with its center on the point its parent is placed at.
fn centered(width: f32, height: f32) -> Div {
    div()
        .absolute()
        .left(px(-width / 2.0))
        .top(px(-height / 2.0))
        .w(px(width))
        .h(px(height))
}

fn disc(diameter: f32) -> Div {
    centered(diameter, diameter).rounded_full()
}

/// The target, with its center in the middle of the window.
pub(super) fn target(diameter: f32) -> Div {
    let line = |x: f32, y: f32, width: f32, height: f32| {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(width))
            .h(px(height))
            .bg(TARGET.line)
    };
    let (edge, long, half) = (diameter / 2.0, even(diameter * LINE), LINE_WIDTH / 2.0);
    div()
        .absolute()
        .left(relative(0.5))
        .top(relative(0.5))
        .child(disc(diameter).bg(TARGET.paper))
        .children(RINGS.map(|part| {
            disc(even(diameter * part))
                .border_2()
                .border_color(TARGET.line)
        }))
        .child(line(-edge, -half, long, LINE_WIDTH))
        .child(line(edge - long, -half, long, LINE_WIDTH))
        .child(line(-half, -edge, LINE_WIDTH, long))
        .child(line(-half, edge - long, LINE_WIDTH, long))
        .child(disc(even(diameter * BULL)).bg(TARGET.bull))
        .child(disc(even(diameter * CENTER)).bg(TARGET.paper))
}

/// The width and height of [`picture`].
pub(super) const PICTURE: f32 = 48.0;
const PICTURE_RING: f32 = 0.7;
const PICTURE_BULL: f32 = 0.36;
const PICTURE_HOLE: f32 = 6.0;

/// A small target with these hits, given as parts of its radius from the center.
pub(super) fn picture(hits: &[[f32; 2]]) -> AnyElement {
    let hits = hits.iter().map(|hit| {
        let [x, y] = hit.map(|part| px(part * PICTURE / 2.0));
        div()
            .absolute()
            .left(x)
            .top(y)
            .child(disc(PICTURE_HOLE + 2.0 * AIM_EDGE).bg(TARGET.bull))
            .child(disc(PICTURE_HOLE).bg(PALETTE.accent))
    });
    let middle = div()
        .absolute()
        .left(relative(0.5))
        .top(relative(0.5))
        .child(disc(PICTURE).bg(TARGET.paper))
        .child(
            disc(even(PICTURE * PICTURE_RING))
                .border_1()
                .border_color(TARGET.line),
        )
        .child(disc(even(PICTURE * PICTURE_BULL)).bg(TARGET.bull))
        .children(hits);
    div()
        .relative()
        .size(px(PICTURE))
        .child(middle)
        .into_any_element()
}

/// The aim, at this part of the window's width and height.
pub(super) fn aim([x, y]: [f32; 2]) -> Div {
    let mark = |edge: f32, color: Rgba| {
        let [long, wide] = AIM_TICK.map(|length| length + 2.0 * edge);
        let away = AIM_GAP + AIM_TICK[0] / 2.0;
        let tick = |x: f32, y: f32, width: f32, height: f32| {
            centered(width, height).ml(px(x * away)).mt(px(y * away))
        };
        [
            tick(-1.0, 0.0, long, wide),
            tick(1.0, 0.0, long, wide),
            tick(0.0, -1.0, wide, long),
            tick(0.0, 1.0, wide, long),
            disc(AIM_DOT + 2.0 * edge),
        ]
        .map(|part| part.rounded_full().bg(color))
    };
    div()
        .absolute()
        .left(relative(x.clamp(0.0, 1.0)))
        .top(relative(y.clamp(0.0, 1.0)))
        .children(mark(AIM_EDGE, TARGET.bull))
        .children(mark(0.0, PALETTE.accent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_fits_beside_the_controls_and_keeps_its_center_between_pixels() {
        for window in [
            [1280.0, 720.0],
            [1920.0, 1080.0],
            [3840.0, 2160.0],
            [1080.0, 1920.0],
        ] {
            let diameter = diameter(window);
            assert!(diameter <= window[0] * 0.38 + 1.0 && diameter <= window[1] * 0.8 + 1.0);
            assert!(diameter <= MAX_DIAMETER);
            assert_eq!(diameter % 2.0, 0.0);
        }
    }
}
