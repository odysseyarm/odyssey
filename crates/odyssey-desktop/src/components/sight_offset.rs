//! Where a tracker sits relative to the sights, drawn from its sight offset.

mod scene;

use gpui::{
    AppContext as _, Bounds, Context, CursorStyle, DragMoveEvent, Empty, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _,
    PathBuilder, Pixels, Point, Render, Rgba, StatefulInteractiveElement as _, Styled as _, Window,
    canvas, div, point, px,
};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;

use self::scene::{Part, Scene, View, scene};
use crate::theme::{Palette, RADIUS, RADIUS_SM, palette};

/// A tracker farther from the sights than this is more likely a bad calibration than a mount.
const PLAUSIBLE_M: f32 = 0.15;
/// Fills the width of the Zero tracker sidebar.
const DRAWING_PX: [f32; 2] = [286.0, 190.0];

pub(crate) fn parse_origin(left: &str, below: &str) -> Result<[f64; 2], String> {
    const MAX_SIGHT_MM: f64 = 300.0;
    let parse = |text: &str| {
        text.trim()
            .parse::<f64>()
            .ok()
            .filter(|mm| mm.abs() <= MAX_SIGHT_MM)
    };
    match (parse(left), parse(below)) {
        (Some(left), Some(below)) => Ok([left / 1000.0, -below / 1000.0]),
        _ => Err(format!(
            "Enter each sight offset within {MAX_SIGHT_MM} mm. Use a negative number for above or right."
        )),
    }
}

/// Words for where the tracker sits. `origin_m` is the sight origin in the tracker's frame, with
/// x to the right and y down when looking toward the screen, so the tracker sits opposite it.
pub(crate) fn position([x, y]: [f32; 2]) -> (String, String) {
    let mm = |m: f32| (m.abs() * 1000.0).round();
    let across = if mm(x) == 0.0 {
        "Centered left to right".to_owned()
    } else {
        let side = if x > 0.0 { "left" } else { "right" };
        format!("{} mm {side} of sight", mm(x))
    };
    let side = if y > 0.0 { "above" } else { "below" };
    (across, format!("{} mm {side} sight", mm(y)))
}

/// What the drawing shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Offset {
    /// The position the hub assumes until one is measured.
    Assumed,
    Saved([f32; 2]),
    /// Typed values that no zero has used yet.
    Typed([f32; 2]),
}

/// The tracker below its sights as a solid drawing that turns when dragged.
pub(crate) struct SightOffset {
    offset: Offset,
    view: View,
    /// Where the pointer was when the view last turned.
    held: Point<Pixels>,
}

/// Marks a drag that started on the drawing.
struct Turning;

impl SightOffset {
    pub(crate) fn new() -> Self {
        Self {
            offset: Offset::Assumed,
            view: View::default(),
            held: Point::default(),
        }
    }

    pub(crate) fn show(&mut self, offset: Offset, cx: &mut Context<'_, Self>) {
        if self.offset != offset {
            self.offset = offset;
            cx.notify();
        }
    }

    fn drawing(
        &self,
        [x, y]: [f32; 2],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let scene = scene([x * -1000.0, y * -1000.0], self.view, DRAWING_PX);
        let colors = *p;
        let label = |[x, y]: [f32; 2], meters: f32| {
            let mm = (meters.abs() * 1000.0).round();
            (mm > 0.0).then(|| {
                div()
                    .absolute()
                    .left(px(x + 6.0))
                    .top(px(y - 9.0))
                    .px_1()
                    .rounded(px(RADIUS_SM))
                    .bg(p.surface)
                    .text_xs()
                    .text_color(p.fg_strong)
                    .child(format!("{mm} mm"))
            })
        };
        let [mut across, down] = scene.labels;
        if (across[0] - down[0]).abs() < 50.0 && (across[1] - down[1]).abs() < 20.0 {
            across[1] = down[1] - 20.0;
        }
        let labels = [label(across, x), label(down, y)];
        div()
            .id("sight-offset")
            .relative()
            .flex_none()
            .w(px(DRAWING_PX[0]))
            .h(px(DRAWING_PX[1]))
            .overflow_hidden()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(p.line)
            .bg(p.surface_alt)
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| this.held = event.position),
            )
            .on_drag(Turning, |_, _, _, cx| cx.new(|_| Empty))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<Turning>, _, cx| {
                let moved = event.event.position - this.held;
                this.held = event.event.position;
                this.view = this.view.turned(moved.x.as_f32(), moved.y.as_f32());
                cx.notify();
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds: Bounds<Pixels>, (), window, _| {
                        paint(&scene, bounds.origin, &colors, window);
                    },
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
            .children(labels.into_iter().flatten())
    }
}

fn paint(scene: &Scene, origin: Point<Pixels>, p: &Palette, window: &mut Window) {
    let at = |[x, y]: [f32; 2]| origin + point(px(x), px(y));
    let mut draw = |points: &[[f32; 2]], stroke: Option<f32>, color: Rgba| {
        let points: Vec<_> = points.iter().map(|point| at(*point)).collect();
        let mut builder =
            stroke.map_or_else(PathBuilder::fill, |width| PathBuilder::stroke(px(width)));
        builder.add_polygon(&points, stroke.is_none());
        // A path that fails to tessellate is a cosmetic loss, not an error.
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    };
    for face in &scene.faces {
        let color = match face.part {
            Part::Body => p.fg_faint,
            Part::Sight => p.fg_strong,
            Part::Tracker => p.accent,
            Part::Lens => p.on_accent,
        };
        draw(&face.outline, None, shade(color, face.light));
    }
    for dash in &scene.sight_line {
        draw(dash, Some(1.5), p.danger);
    }
    draw(&scene.offset, Some(2.0), p.fg_strong);
}

/// Darkens the sides that face away from the light.
fn shade(color: Rgba, light: f32) -> Rgba {
    let level = 0.45 + 0.55 * light;
    Rgba {
        r: color.r * level,
        g: color.g * level,
        b: color.b * level,
        a: color.a,
    }
}

impl Render for SightOffset {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &palette(cx);
        let origin = match self.offset {
            Offset::Assumed => DEFAULT_SIGHT_ORIGIN.xy().into(),
            Offset::Saved(origin) | Offset::Typed(origin) => origin,
        };
        let (across, height) = position(origin);
        let (status, ink) = match self.offset {
            Offset::Assumed => ("Assumed, not measured yet", p.fg_muted),
            _ if origin[0].hypot(origin[1]) > PLAUSIBLE_M => (
                "Farther than most mounts. Check the sight offset if this looks wrong.",
                p.warning_ink,
            ),
            Offset::Saved(_) => ("Calibrated", p.success_ink),
            Offset::Typed(_) => ("Not used yet. Zero again to apply it.", p.fg_muted),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child("Sight offset"),
            )
            .child(self.drawing(origin, p, cx))
            .child(format!("{across}, {height}"))
            .child(div().text_color(ink).child(status))
            .child(div().text_color(p.fg_muted).child(
                "The orange box is the tracker and the dashed line runs from your sights to the screen. Drag to turn the drawing. The gun is only an example.",
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sight_edits_convert_signed_mm_and_reject_invalid_values() {
        assert_eq!(parse_origin(" -18.5 ", "64"), Ok([-0.0185, -0.064]));
        assert_eq!(parse_origin("300", "-300"), Ok([0.3, 0.3]));
        for input in ["", "NaN", "inf", "300.1"] {
            assert!(parse_origin(input, "0").is_err(), "{input:?}");
            assert!(parse_origin("0", input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn the_tracker_sits_opposite_the_sight_origin() {
        assert_eq!(
            position([0.018, -0.0724]),
            (
                "18 mm left of sight".to_owned(),
                "72 mm below sight".to_owned()
            )
        );
        assert_eq!(
            position([-0.004, 0.01]),
            (
                "4 mm right of sight".to_owned(),
                "10 mm above sight".to_owned()
            )
        );
        assert_eq!(
            position(DEFAULT_SIGHT_ORIGIN.xy().into()).0,
            "Centered left to right"
        );
    }
}
