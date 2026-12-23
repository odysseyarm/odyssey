//! Where a tracker sits relative to the sights, drawn from its sight offset.

mod mesh;
mod model;
mod render;
mod scene;

use std::sync::Arc;

use gpui::{
    AppContext as _, Context, CursorStyle, DragMoveEvent, Empty, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, ParentElement as _, Pixels,
    Point, Render, RenderImage, Rgba, StatefulInteractiveElement as _, Styled as _, Window, div,
    img, px,
};
use image::{Frame, RgbaImage};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;

use self::model::{Part, pistol};
use self::render::{Color, Inks};
use self::scene::{Picture, Shot, View};
use super::wizard::FrameSlot;
use crate::theme::{ART, Palette, RADIUS, RADIUS_SM, palette};

/// A tracker farther from the sights than this is more likely a bad calibration than a mount.
const PLAUSIBLE_M: f32 = 0.15;
/// Fills the width of the Zero tracker sidebar.
const DRAWING_PX: [f32; 2] = [286.0, 200.0];

/// The mounts whose sight origin needs no measuring.
pub(crate) fn presets() -> [(&'static str, [f32; 2]); 2] {
    [
        ("Picatinny rail, handgun", DEFAULT_SIGHT_ORIGIN.xy().into()),
        ("ATS boresighted", [0.0; 2]),
    ]
}

/// The left and below fields for `origin_m`, in millimeters.
pub(crate) fn field_text([x, y]: [f32; 2]) -> [String; 2] {
    // Adding zero turns a negative zero positive, so the field never shows "-0".
    [x, -y].map(|m| format!("{}", (f64::from(m) * 1e6).round() / 1e3 + 0.0))
}

/// The sight origin in meters. A blank field takes its value from [`DEFAULT_SIGHT_ORIGIN`], which
/// is also what its placeholder shows.
pub(crate) fn parse_origin(left: &str, below: &str) -> Result<[f64; 2], String> {
    const MAX_SIGHT_MM: f64 = 300.0;
    let placeholders = field_text(DEFAULT_SIGHT_ORIGIN.xy().into());
    let parse = |text: &str, placeholder: &str| {
        let text = match text.trim() {
            "" => placeholder,
            typed => typed,
        };
        text.parse::<f64>()
            .ok()
            .filter(|mm| mm.abs() <= MAX_SIGHT_MM)
    };
    match (
        parse(left, &placeholders[0]),
        parse(below, &placeholders[1]),
    ) {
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

/// The ATS on a sample pistol, as a solid drawing that turns when dragged.
pub(crate) struct SightOffset {
    offset: Offset,
    view: View,
    /// Where the pointer was when the view last turned.
    held: Point<Pixels>,
    pistol: Arc<[Part]>,
    drawn: Option<Drawn>,
    /// A picture is being painted in the background.
    painting: bool,
    slot: FrameSlot,
}

/// The picture on the page and what it shows.
struct Drawn {
    shot: Shot,
    samples: usize,
    image: Arc<RenderImage>,
    labels: [[f32; 2]; 2],
}

/// Marks a drag that started on the drawing.
struct Turning;

impl SightOffset {
    pub(crate) fn new() -> Self {
        Self {
            offset: Offset::Assumed,
            view: View::default(),
            held: Point::default(),
            pistol: pistol().into(),
            drawn: None,
            painting: false,
            slot: FrameSlot::default(),
        }
    }

    pub(crate) fn show(&mut self, offset: Offset, cx: &mut Context<'_, Self>) {
        if self.offset != offset {
            self.offset = offset;
            cx.notify();
        }
    }

    /// Paints `shot` in the background unless it is on the page. A new view gets a quick picture
    /// first, so the drawing keeps up with a drag, and a smooth one once it rests.
    fn paint(&mut self, shot: Shot, cx: &mut Context<'_, Self>) {
        const QUICK: usize = 1;
        // Dense displays need fewer samples for the same smoothness.
        let smooth = if shot.density < 1.5 { 3 } else { 2 };
        let samples = match &self.drawn {
            Some(drawn) if drawn.shot == shot && drawn.samples == smooth => return,
            Some(drawn) if drawn.shot == shot => smooth,
            _ => QUICK,
        };
        if self.painting {
            return;
        }
        self.painting = true;
        let pistol = Arc::clone(&self.pistol);
        let painted = cx.background_spawn(async move {
            let Picture { pixels, labels } = shot.take(&pistol, samples);
            Drawn {
                shot,
                samples,
                image: image(&pixels, &shot),
                labels,
            }
        });
        cx.spawn(async move |this, cx| {
            let drawn = painted.await;
            let _ = this.update(cx, |this, cx| {
                this.drawn = Some(drawn);
                this.painting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn drawing(
        &mut self,
        [x, y]: [f32; 2],
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let shot = Shot {
            tracker: [x * -1000.0, y * -1000.0],
            view: self.view,
            inks: inks(p),
            size: DRAWING_PX,
            density: window.scale_factor(),
        };
        self.paint(shot, cx);
        let image = self.drawn.as_ref().map(|drawn| Arc::clone(&drawn.image));
        self.slot.show(image.as_ref(), window);
        let labels = self
            .drawn
            .iter()
            .flat_map(|drawn| labels(drawn, p))
            .collect::<Vec<_>>();
        div()
            .id("sight-offset")
            .relative()
            .flex_none()
            .w(px(DRAWING_PX[0]))
            .h(px(DRAWING_PX[1]))
            .overflow_hidden()
            .rounded(px(RADIUS))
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
            .children(image.map(|image| img(image).size_full().rounded(px(RADIUS))))
            .children(labels)
    }
}

/// The distances, written beside their lines: across above it, down on the side away from the
/// pistol.
fn labels(drawn: &Drawn, p: &Palette) -> impl Iterator<Item = gpui::Div> + use<> {
    const WIDTH: f32 = 48.0;
    const HEIGHT: f32 = 18.0;
    let [mut across, mut down] = drawn.labels;
    let [right, below] = drawn.shot.tracker.map(|mm| mm.abs().round());
    let outward = if down[0] < DRAWING_PX[0] / 2.0 {
        -1.0
    } else {
        1.0
    };
    down[0] += outward * (WIDTH / 2.0 + 5.0);
    across[1] -= HEIGHT / 2.0 + 5.0;
    if (across[0] - down[0]).abs() < WIDTH && (across[1] - down[1]).abs() < HEIGHT {
        across[1] = down[1] - HEIGHT;
    }
    let p = *p;
    [(across, right), (down, below)]
        .into_iter()
        .filter(|(_, mm)| *mm > 0.0)
        .map(move |([x, y], mm)| {
            let within = |at: f32, length: f32, side: f32| {
                (at - length / 2.0).clamp(4.0, side - length - 4.0)
            };
            div()
                .absolute()
                .left(px(within(x, WIDTH, DRAWING_PX[0])))
                .top(px(within(y, HEIGHT, DRAWING_PX[1])))
                .w(px(WIDTH))
                .h(px(HEIGHT))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .bg(p.surface)
                .text_xs()
                .text_color(p.fg_strong)
                .child(format!("{mm} mm"))
        })
}

fn inks(p: &Palette) -> Inks {
    let color = |Rgba { r, g, b, .. }: Rgba| -> Color { [r, g, b] };
    Inks {
        background: color(p.surface_alt),
        outline: color(p.art_outline),
        slide: color(ART.slide),
        frame: color(ART.frame),
        grip: color(ART.grip),
        recess: color(ART.recess),
        tracker: color(ART.tracker),
        screw: color(ART.screw),
        glass: color(ART.glass),
        sight_line: color(p.accent_ink),
        measure: color(p.fg_strong),
    }
}

/// Packs a picture for GPUI, which wants blue first.
fn image(pixels: &[Color], shot: &Shot) -> Arc<RenderImage> {
    let [width, height] = shot.size.map(|side| (side * shot.density).round() as u32);
    let bytes = pixels
        .iter()
        .flat_map(|[r, g, b]| {
            let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0).round() as u8;
            [byte(*b), byte(*g), byte(*r), u8::MAX]
        })
        .collect();
    let picture = RgbaImage::from_raw(width, height, bytes).expect("a byte for each part");
    Arc::new(RenderImage::new([Frame::new(picture)]))
}

impl Render for SightOffset {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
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
            .child(self.drawing(origin, p, window, cx))
            .child(format!("{across}, {height}"))
            .child(div().text_color(ink).child(status))
            .child(div().text_color(p.fg_muted).child(
                "The dashed line is your line of sight. Drag the picture to turn it. The pistol and mount are examples.",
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
        for input in ["NaN", "inf", "300.1"] {
            assert!(parse_origin(input, "0").is_err(), "{input:?}");
            assert!(parse_origin("0", input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn a_blank_field_uses_its_placeholder() {
        assert_eq!(parse_origin("", " "), Ok([0.0, -0.0635]));
        assert_eq!(parse_origin("12", ""), Ok([0.012, -0.0635]));
        assert_eq!(parse_origin("", "20"), Ok([0.0, -0.02]));
    }

    #[test]
    fn a_preset_fills_the_fields_with_its_own_origin() {
        for (name, origin) in presets() {
            let [left, below] = field_text(origin);
            let parsed = parse_origin(&left, &below).unwrap().map(|m| m as f32);
            assert_eq!(parsed, origin, "{name}: {left:?}, {below:?}");
        }
        assert_eq!(field_text([0.0; 2]), ["0", "0"]);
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
