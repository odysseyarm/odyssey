//! A small drawing of a calibrated screen with its six markers. They light up while a tracker sees
//! them, or an arrow shows which one to move.

use gpui::{
    AnyElement, App, Bounds, Div, FontWeight, IntoElement, ParentElement as _, PathBuilder, Pixels,
    Point, Rgba, Styled as _, Window, canvas, div, point, px, relative,
};
use odyssey_hub_server_interface::{CalibratedScreen, MarkerMove, Vector2};

use crate::theme::{Palette, RADIUS_SM};

/// Room around the picture for markers beside it, in multiples of its width.
const MARGIN: f32 = 0.08;
const MARKER: f32 = 10.0;
/// The glow of a marker that a tracker sees.
const GLOW: f32 = 18.0;
/// The ring around the marker to move, and the one where it goes.
const RING: f32 = 20.0;
const ARROW_WIDTH: f32 = 3.0;
const ARROW_HEAD: f32 = 6.0;

/// Where something is in the drawing, in 0..1 of its width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    x: f32,
    y: f32,
}

impl Place {
    fn in_bounds(self, bounds: Bounds<Pixels>) -> Point<Pixels> {
        bounds.origin + point(bounds.size.width * self.x, bounds.size.height * self.y)
    }
}

/// Height of the margin in multiples of the picture's height.
fn vertical_margin(aspect: f32) -> f32 {
    MARGIN * aspect
}

/// From 0..1 of the picture to 0..1 of the drawing, which has a margin around it.
fn place(at: &Vector2, aspect: f32) -> Place {
    let vertical = vertical_margin(aspect);
    Place {
        x: (at.x + MARGIN) / (1.0 + 2.0 * MARGIN),
        y: (at.y + vertical) / (1.0 + 2.0 * vertical),
    }
}

/// Which way the marker goes, as someone in front of the screen sees it.
pub(crate) fn direction(from: &Vector2, fix: &MarkerMove, aspect: f32) -> &'static str {
    let to = fix.to.as_ref().unwrap_or(from);
    let (x, y) = ((to.x - from.x) * aspect, to.y - from.y);
    match (x.abs() > y.abs(), x > 0.0, y > 0.0) {
        (true, true, _) => "to the right",
        (true, false, _) => "to the left",
        (false, _, true) => "down",
        (false, _, false) => "up",
    }
}

fn aspect(screen: &CalibratedScreen) -> f32 {
    if screen.height_m > 0.0 {
        screen.width_m / screen.height_m
    } else {
        16.0 / 9.0
    }
}

/// What the markers in the drawing show.
pub(crate) enum Markers<'a> {
    /// Only where they are.
    Plain,
    /// Whether a tracker sees them right now.
    Seen(bool),
    /// An arrow from one of them to where it goes, and how far that is.
    Move(&'a MarkerMove, String),
}

/// `screen` with `name` in the middle.
pub(crate) fn screen_picture(
    screen: &CalibratedScreen,
    name: impl IntoElement,
    show: &Markers<'_>,
    p: &Palette,
) -> Div {
    let aspect = aspect(screen);
    let vertical = vertical_margin(aspect);
    let from_edge = |margin: f32| relative(margin / (1.0 + 2.0 * margin));
    let seen = matches!(show, Markers::Seen(true));
    let picture = div()
        .absolute()
        .left(from_edge(MARGIN))
        .right(from_edge(MARGIN))
        .top(from_edge(vertical))
        .bottom(from_edge(vertical))
        .rounded(px(RADIUS_SM))
        .border_2()
        .border_color(if seen { p.accent } else { p.art_outline })
        .bg(if seen { p.accent_soft } else { p.surface_alt })
        .flex()
        .items_center()
        .justify_center()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.fg_strong)
        .child(name);
    let color = |index: usize| match show {
        Markers::Plain | Markers::Seen(true) => p.accent,
        Markers::Move(fix, _) if fix.marker as usize == index => p.accent,
        Markers::Seen(false) | Markers::Move(..) => p.fg_faint,
    };
    let places = || {
        let markers = screen.markers.iter();
        markers.map(|marker| place(marker, aspect))
    };
    let glow = Rgba {
        a: 0.35,
        ..p.accent
    };
    let glows = seen
        .then(|| places().map(move |at| centered(at, GLOW).bg(glow)))
        .into_iter()
        .flatten();
    let markers = places()
        .enumerate()
        .map(|(index, at)| centered(at, MARKER).bg(color(index)));
    let arrow = match show {
        Markers::Move(fix, distance) => screen
            .markers
            .get(fix.marker as usize)
            .zip(fix.to.as_ref())
            .map(|(from, to)| arrow(place(from, aspect), place(to, aspect), distance.clone(), p)),
        Markers::Plain | Markers::Seen(_) => None,
    };
    div()
        .relative()
        .w_full()
        .aspect_ratio(aspect * (1.0 + 2.0 * MARGIN) / (1.0 + 2.0 * vertical))
        .child(picture)
        .children(glows)
        .children(markers)
        .children(arrow.into_iter().flatten())
}

/// A round thing of `size` pixels around `at`.
fn centered(at: Place, size: f32) -> Div {
    div()
        .absolute()
        .left(relative(at.x))
        .top(relative(at.y))
        .ml(px(-size / 2.0))
        .mt(px(-size / 2.0))
        .size(px(size))
        .rounded_full()
}

/// The rings where the marker is and where it goes, the arrow between them, and the distance beside
/// it, on the side of the picture's middle.
fn arrow(from: Place, to: Place, distance: String, p: &Palette) -> [AnyElement; 4] {
    let color = p.accent_ink;
    let middle = Place {
        x: f32::midpoint(from.x, to.x),
        y: f32::midpoint(from.y, to.y),
    };
    let label = div()
        .absolute()
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color);
    let beside = px(RING / 2.0 + 2.0);
    let label = if (from.x - to.x).abs() > (from.y - to.y).abs() {
        let label = label
            .left(relative(middle.x - 0.25))
            .w(relative(0.5))
            .flex()
            .justify_center();
        if middle.y < 0.5 {
            label.top(relative(middle.y)).mt(beside)
        } else {
            label.bottom(relative(1.0 - middle.y)).mb(beside)
        }
    } else {
        let label = label.top(relative(middle.y)).mt(px(-10.0));
        if middle.x < 0.5 {
            label.left(relative(middle.x)).ml(beside)
        } else {
            label.right(relative(1.0 - middle.x)).mr(beside)
        }
    };
    [
        centered(from, RING)
            .border_2()
            .border_color(color)
            .into_any_element(),
        centered(to, RING)
            .border_2()
            .border_dashed()
            .border_color(color)
            .into_any_element(),
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
                paint_arrow(from.in_bounds(bounds), to.in_bounds(bounds), color, window);
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element(),
        label.child(distance).into_any_element(),
    ]
}

/// The arrow from one ring to the other, as far as there is room between them.
fn paint_arrow(from: Point<Pixels>, to: Point<Pixels>, color: Rgba, window: &mut Window) {
    let (dx, dy) = (f32::from(to.x - from.x), f32::from(to.y - from.y));
    let length = dx.hypot(dy);
    let gap = RING / 2.0 + 2.0;
    if length <= 2.0 * gap {
        return;
    }
    let (x, y) = (dx / length, dy / length);
    let along = |distance: f32, aside: f32| {
        point(
            from.x + px(x * distance - y * aside),
            from.y + px(y * distance + x * aside),
        )
    };
    let tip = length - gap;
    let head = ARROW_HEAD.min(tip - gap);
    let mut builder = PathBuilder::stroke(px(ARROW_WIDTH));
    builder.move_to(along(gap, 0.0));
    builder.line_to(along(tip, 0.0));
    builder.move_to(along(tip - head, head));
    builder.line_to(along(tip, 0.0));
    builder.line_to(along(tip - head, -head));
    // A path that fails to tessellate is a cosmetic loss, not an error.
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_the_picture_is_the_middle_of_the_drawing() {
        for aspect in [16.0 / 9.0, 1.0, 0.5] {
            let middle = place(&Vector2 { x: 0.5, y: 0.5 }, aspect);
            assert!((middle.x - 0.5).abs() < 1e-6 && (middle.y - 0.5).abs() < 1e-6);
            // The margin is as wide as it is high.
            let corner = place(&Vector2 { x: 0.0, y: 0.0 }, aspect);
            let height = (1.0 + 2.0 * vertical_margin(aspect)) / aspect;
            assert!((corner.x * (1.0 + 2.0 * MARGIN) - corner.y * height).abs() < 1e-6);
        }
    }

    #[test]
    fn a_move_says_which_way() {
        let from = Vector2 { x: 0.5, y: 0.0 };
        for (x, y, way) in [
            (0.7, 0.0, "to the right"),
            (0.3, 0.0, "to the left"),
            (0.5, 0.3, "down"),
            (0.5, -0.3, "up"),
        ] {
            let fix = MarkerMove {
                to: Some(Vector2 { x, y }),
                ..MarkerMove::default()
            };
            assert_eq!(direction(&from, &fix, 16.0 / 9.0), way);
        }
    }
}
