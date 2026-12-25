//! What the pattern window draws in each mode.
//!
//! Every picture is laid out in the monitor's own pixel units and scaled to the
//! window, so the ruler and the card are as long as the tech is told they are.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Bounds, Corners, FontWeight, IntoElement as _,
    ParentElement as _, PathBuilder, Pixels, Rgba, Styled as _, Transformation, WindowAppearance,
    black, canvas, div, fill, point, px, radians, size, svg, white,
};
use odyssey_autocalib::pattern::Pattern;

use crate::theme::{MOTION_FEEDBACK, Palette, RADIUS_LG};
use crate::views::calibrate::automatic::reference;

const HINT_FONT_SIZE: f32 = 28.0;

const TRACKER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none" stroke="black" stroke-width="3" stroke-linejoin="round">
    <rect x="8" y="17" width="32" height="21" rx="6"/>
    <path d="M18 17V9h12v8M13 27h4m14 0h4"/>
    <circle cx="24" cy="27" r="4"/>
</svg>"#;

/// Half the height of the tick at each end of the ruler's line, in pixels.
const RULER_TICK_HALF_HEIGHT: f64 = 40.0;
/// Gap from the ruler's line to its instructions, and to the second line.
const RULER_HINT_OFFSET: f64 = 96.0;
const RULER_BACK_HINT_OFFSET: f64 = 144.0;
/// Thickness of the white frame around the card's inside, in pixels.
const CARD_FRAME: f64 = 4.0;
/// Gap from the card's frame to its instructions, and to the second line.
const CARD_HINT_OFFSET: f64 = 64.0;
const CARD_BACK_HINT_OFFSET: f64 = 112.0;

/// Maps the monitor's pixel units onto the window.
#[derive(Clone, Copy)]
pub(super) struct Scale {
    /// The monitor's size in its own pixels.
    pub width: f64,
    pub height: f64,
    /// Window pixels per monitor pixel.
    pub x: f32,
    pub y: f32,
}

impl Scale {
    fn px_x(self, value: f64) -> Pixels {
        px(value as f32 * self.x)
    }

    fn px_y(self, value: f64) -> Pixels {
        px(value as f32 * self.y)
    }

    /// A white rectangle at monitor-pixel coordinates.
    fn rect(self, x: f64, y: f64, width: f64, height: f64) -> gpui::Div {
        div()
            .absolute()
            .left(self.px_x(x))
            .top(self.px_y(y))
            .w(self.px_x(width))
            .h(self.px_y(height))
            .bg(white())
    }

    /// One line of instructions, centered on the screen.
    fn hint(self, y: f64, text: &'static str, color: Rgba) -> gpui::Div {
        div()
            .absolute()
            .left(px(0.0))
            .w(self.px_x(self.width))
            .top(self.px_y(y - f64::from(HINT_FONT_SIZE)))
            .flex()
            .justify_center()
            .text_size(px(HINT_FONT_SIZE * self.y))
            .text_color(color)
            .child(text)
    }
}

/// The border ring and corner brackets, whose visibility tells the camera
/// whether the display crops the picture, and the dots. The dots stay round
/// because the pattern's aspect is the monitor's.
pub(super) fn pattern_picture(pattern: Rc<Pattern>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let sx = w / pattern.aspect() as f32;
            let white = white();
            for rect in pattern.frame_rects() {
                let origin = bounds.origin + point(px(rect.x as f32 * sx), px(rect.y as f32 * h));
                let extent = size(px(rect.width as f32 * sx), px(rect.height as f32 * h));
                window.paint_quad(fill(Bounds::new(origin, extent), white));
            }
            for dot in pattern.dots().iter().filter(|dot| !dot.covered) {
                let radius = dot.radius_h as f32 * h;
                let center = bounds.origin + point(px(dot.u as f32 * w), px(dot.v as f32 * h));
                let corner = point(center.x - px(radius), center.y - px(radius));
                window.paint_quad(
                    fill(
                        Bounds::new(corner, size(px(2.0 * radius), px(2.0 * radius))),
                        white,
                    )
                    .corner_radii(Corners::all(px(radius))),
                );
            }
        },
    )
    .size_full()
    .into_any_element()
}

/// The dots with a QR code of `url` and one line under it, in the square the pattern leaves free.
/// The square is white, because a code needs a light border around it.
pub(super) fn phone_picture(scale: Scale, pattern: &Rc<Pattern>, url: &str) -> AnyElement {
    /// The line's share of the square, at the bottom.
    const LINE_SHARE: f64 = 0.11;
    let dots = pattern_picture(Rc::clone(pattern));
    let Some(square) = pattern.code_rect() else {
        return dots;
    };
    let code = match qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium) {
        Ok(code) => code,
        Err(error) => {
            tracing::error!("the address doesn't fit a QR code: {error}");
            return dots;
        }
    };
    // The square is given in screen heights.
    let [left, top, side] = [square.x, square.y, square.height].map(|v| v * scale.height);
    let modules = canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let count = code.size();
            // Four free modules on each side, as readers expect. Whole pixels keep them sharp.
            let factor = window.scale_factor();
            let module = f32::from(bounds.size.height) * factor / (count + 8) as f32;
            let module = module.floor().max(1.0) / factor;
            let across = f32::from(bounds.size.width) - module * count as f32;
            let first = bounds.origin + point(px(across / 2.0), px(4.0 * module));
            for y in 0..count {
                for x in (0..count).filter(|&x| code.get_module(x, y)) {
                    let at = first + point(px(module * x as f32), px(module * y as f32));
                    window.paint_quad(fill(Bounds::new(at, size(px(module), px(module))), black()));
                }
            }
        },
    )
    .w_full()
    .h(scale.px_y(side * (1.0 - LINE_SHARE)));
    div()
        .size_full()
        .child(dots)
        .child(
            div()
                .absolute()
                .left(scale.px_x(left))
                .top(scale.px_y(top))
                .w(scale.px_x(side))
                .h(scale.px_y(side))
                .bg(white())
                .flex()
                .flex_col()
                .items_center()
                .child(modules)
                .child(
                    div()
                        .text_size(scale.px_y(side * 0.055))
                        .text_color(black())
                        .child("Scan with your phone's camera"),
                ),
        )
        .into_any_element()
}

pub(super) fn manual_aim_picture(
    scale: Scale,
    index: usize,
    status: gpui::SharedString,
    progress: f32,
    spots: &[[f32; 2]],
    guide: Option<gpui::SharedString>,
    brightness: Option<&super::mode::BrightnessView>,
) -> AnyElement {
    let palette = Palette::for_appearance(WindowAppearance::Dark);
    let aim = crate::views::calibrate::manual::aim(index);
    let x = scale.px_x(aim.target[0] * scale.width);
    let y = scale.px_y(aim.target[1] * scale.height);
    let fraction = progress.clamp(0.0, 1.0);
    let color = if fraction >= 1.0 {
        palette.success_ink
    } else {
        palette.accent
    };
    let complete = fraction >= 1.0;
    let canvas = canvas(
        move |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let center = point(bounds.origin.x + x, bounds.origin.y + y);
            for (radius, shade) in [(35.0, palette.line_strong), (19.0, palette.fg_faint)] {
                let radius = px(radius);
                let top = point(center.x, center.y - radius);
                let bottom = point(center.x, center.y + radius);
                let mut builder = PathBuilder::stroke(px(1.0));
                builder.move_to(top);
                builder.arc_to(point(radius, radius), px(0.0), false, true, bottom);
                builder.arc_to(point(radius, radius), px(0.0), false, true, top);
                if let Ok(path) = builder.build() {
                    window.paint_path(path, shade);
                }
            }
            if fraction > 0.0 {
                let radius = px(29.0);
                let start = point(center.x, center.y - radius);
                let mut builder = PathBuilder::stroke(px(3.0));
                builder.move_to(start);
                if fraction >= 1.0 {
                    let opposite = point(center.x, center.y + radius);
                    builder.arc_to(point(radius, radius), px(0.0), false, true, opposite);
                    builder.arc_to(point(radius, radius), px(0.0), false, true, start);
                } else {
                    let angle = std::f32::consts::TAU * fraction - std::f32::consts::FRAC_PI_2;
                    let end = point(
                        center.x + px(29.0 * angle.cos()),
                        center.y + px(29.0 * angle.sin()),
                    );
                    builder.arc_to(point(radius, radius), px(0.0), fraction > 0.5, true, end);
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }
            let pip = px(4.0);
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(center.x - pip, center.y - pip),
                        size(pip * 2.0, pip * 2.0),
                    ),
                    palette.fg_strong,
                )
                .corner_radii(Corners::all(pip)),
            );
        },
    )
    .size_full();
    let top_prompt = aim.target[1] >= 0.5;
    let distance_step = match aim.distance {
        "Near" => 0,
        "Midway" => 1,
        _ => 2,
    };
    let tilt = match aim.tilt {
        -25 => "Tilt about 25° left",
        25 => "Tilt about 25° right",
        _ => "No tilt",
    };
    let tracker = svg()
        .data(TRACKER)
        .size(px(48.))
        .text_color(palette.accent)
        .with_animation(
            ("tilt", index),
            Animation::new(MOTION_FEEDBACK).with_easing(gpui::ease_out_quint()),
            move |icon, t| {
                icon.with_transformation(Transformation::rotate(radians(
                    t * f32::from(aim.tilt).to_radians(),
                )))
            },
        );
    let directions = div()
        .flex()
        .items_center()
        .gap_3()
        .px_5()
        .py_2()
        .rounded(px(RADIUS_LG))
        .bg(palette.surface)
        .border_1()
        .border_color(palette.line)
        .text_xl()
        .font_weight(FontWeight::SEMIBOLD)
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .w(px(4.))
                        .h(px(28.))
                        .rounded_full()
                        .bg(palette.fg_muted),
                )
                .children((0..3).map(|i| {
                    let active = i == distance_step;
                    div()
                        .size(px(12.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .rounded_full()
                                .size(px(if active { 12. } else { 6. }))
                                .bg(if active {
                                    palette.accent
                                } else {
                                    palette.fg_faint
                                }),
                        )
                })),
        )
        .child(aim.distance)
        .child(div().w(px(1.)).h(px(32.)).bg(palette.line_strong))
        .child(crate::views::calibrate::manual::target_place(aim.target))
        .child(div().w(px(1.)).h(px(32.)).bg(palette.line_strong))
        .child(tracker)
        .child(tilt);
    let progress = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().mr_2().text_color(palette.fg_muted).child(format!(
            "{} {} of {}",
            if aim.check { "Check aim" } else { "Aim" },
            index + 1,
            aim.total
        )))
        .children((0..aim.total).map(|step| {
            let done = step < index || (step == index && complete);
            let current = step == index && !done;
            div()
                .h(px(10.))
                .w(px(if current { 24. } else { 10. }))
                .rounded_full()
                .bg(if done {
                    palette.success
                } else if current {
                    palette.accent
                } else {
                    palette.line_strong
                })
        }));
    div()
        .font_family("Inter")
        .relative()
        .size_full()
        .bg(palette.canvas)
        .text_color(palette.fg)
        .child(canvas)
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .w_full()
                .when(top_prompt, |el| el.top(px(32.)))
                .when(!top_prompt, |el| el.bottom(px(32.)))
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .child(progress)
                .child(directions)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_4()
                        .when(spots.len() != MARKERS, |row| {
                            row.child(tracker_view(spots, &palette))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .max_w(px(VIEWFINDER_TEXT_WIDTH))
                                .child(
                                    div()
                                        .text_2xl()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(color)
                                        .child(status),
                                )
                                .children(brightness.map(|b| brightness_control(b, &palette)))
                                .children(
                                    guide
                                        .map(|text| div().text_color(palette.fg_muted).child(text)),
                                ),
                        ),
                ),
        )
        .child(
            div()
                .absolute()
                .bottom(px(20.))
                .right(px(24.))
                .text_color(palette.fg_muted)
                .child("Esc to cancel"),
        )
        .into_any_element()
}

/// The brightness position as a row of steps, with the setting behind it and the keys.
fn brightness_control(brightness: &super::mode::BrightnessView, palette: &Palette) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .mr_2()
                        .text_color(palette.fg_muted)
                        .child("Brightness"),
                )
                .children((0..brightness.levels).map(|step| {
                    div().h(px(10.)).w(px(10.)).rounded_full().bg(
                        match step.cmp(&brightness.level) {
                            std::cmp::Ordering::Equal => palette.accent,
                            std::cmp::Ordering::Less => palette.fg_faint,
                            std::cmp::Ordering::Greater => palette.line_strong,
                        },
                    )
                })),
        )
        .child(
            div()
                .text_sm()
                .text_color(palette.fg_muted)
                .child(format!("{}. Up and Down keys change it.", brightness.label)),
        )
        .into_any_element()
}

/// Size of the picture of what the tracker sees, in pixels. It keeps the sensor's 4:3 shape.
const VIEWFINDER_WIDTH: f32 = 160.0;
const VIEWFINDER_HEIGHT: f32 = 120.0;
const VIEWFINDER_TEXT_WIDTH: f32 = 360.0;
/// Radius of the dot drawn for each spot, in pixels.
const SPOT_RADIUS: f32 = 4.0;
/// The number of markers a screen shows.
const MARKERS: usize = 6;

/// What the tracker sees, as a small frame with a dot for each spot. The dots are green when
/// exactly the six markers are in view, and amber while a marker is missing or extra spots are.
fn tracker_view(spots: &[[f32; 2]], palette: &Palette) -> AnyElement {
    let spots = spots.to_vec();
    let dot = if spots.len() == MARKERS {
        palette.success
    } else {
        palette.warning
    };
    let border = palette.line_strong;
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(
            div()
                .w(px(VIEWFINDER_WIDTH))
                .h(px(VIEWFINDER_HEIGHT))
                .rounded(px(RADIUS_LG / 2.0))
                .border_1()
                .border_color(border)
                .bg(palette.surface)
                .child(
                    canvas(
                        move |_, _, _| (),
                        move |bounds: Bounds<Pixels>, (), window, _| {
                            for [x, y] in &spots {
                                let center = point(
                                    bounds.origin.x + bounds.size.width * x.clamp(0.0, 1.0),
                                    bounds.origin.y + bounds.size.height * y.clamp(0.0, 1.0),
                                );
                                let radius = px(SPOT_RADIUS);
                                window.paint_quad(
                                    fill(
                                        Bounds::new(
                                            point(center.x - radius, center.y - radius),
                                            size(radius * 2.0, radius * 2.0),
                                        ),
                                        dot,
                                    )
                                    .corner_radii(Corners::all(radius)),
                                );
                            }
                        },
                    )
                    .size_full(),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(palette.fg_muted)
                .child("What the tracker sees"),
        )
        .into_any_element()
}

pub(super) fn ruler_picture(
    line_px: u32,
    covers_wizard: bool,
    scale: Scale,
    hint_color: Rgba,
) -> AnyElement {
    let line = f64::from(line_px);
    let x0 = ((scale.width - line) / 2.0).floor();
    let y = (scale.height / 2.0).floor();
    let tick_top = y - RULER_TICK_HALF_HEIGHT;
    let tick_height = 2.0 * RULER_TICK_HALF_HEIGHT;
    div()
        .size_full()
        .relative()
        .child(scale.rect(x0, y - 1.0, line, 2.0))
        .child(scale.rect(x0 - 1.0, tick_top, 2.0, tick_height))
        .child(scale.rect(x0 + line - 1.0, tick_top, 2.0, tick_height))
        .child(scale.hint(
            y + RULER_HINT_OFFSET,
            "Measure from the middle of one tick to the middle of the other",
            hint_color,
        ))
        .when(covers_wizard, |picture| {
            picture.child(scale.hint(
                y + RULER_BACK_HINT_OFFSET,
                "Press Escape or Enter to return, then enter the length you read",
                hint_color,
            ))
        })
        .into_any_element()
}

pub(super) fn card_picture(
    width_px: f64,
    covers_wizard: bool,
    scale: Scale,
    hint_color: Rgba,
) -> AnyElement {
    let height_px = width_px * reference::CARD_HEIGHT_MM / reference::CARD_WIDTH_MM;
    let radius = width_px * reference::CARD_CORNER_OF_WIDTH;
    let (left, top) = (
        (scale.width - width_px) / 2.0,
        (scale.height - height_px) / 2.0,
    );
    let hint_base = top + height_px + CARD_FRAME;
    // A white frame whose inside edge is exactly the card: a card of the right
    // size fills it with no dark gap and covers none of it.
    let frame = scale
        .rect(
            left - CARD_FRAME,
            top - CARD_FRAME,
            width_px + 2.0 * CARD_FRAME,
            height_px + 2.0 * CARD_FRAME,
        )
        .rounded(scale.px_x(radius + CARD_FRAME));
    let inside = scale
        .rect(left, top, width_px, height_px)
        .bg(black())
        .rounded(scale.px_x(radius));
    div()
        .size_full()
        .relative()
        .child(frame)
        .child(inside)
        .child(scale.hint(
            hint_base + CARD_HINT_OFFSET,
            "Hold a card flat against the screen, inside the frame",
            hint_color,
        ))
        .when(covers_wizard, |picture| {
            picture.child(scale.hint(
                hint_base + CARD_BACK_HINT_OFFSET,
                "Use the arrow keys to resize the frame until it matches the card (Page Up and Page Down for bigger steps). Then press Enter.",
                hint_color,
            ))
        })
        .into_any_element()
}

pub(super) fn countdown(seconds: u32) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_6()
        .text_color(white())
        .child(div().text_size(px(30.0)).opacity(0.8).child("Measuring in"))
        .child(
            div()
                .text_size(px(224.0))
                .line_height(px(224.0))
                .font_weight(FontWeight::BOLD)
                .child(seconds.to_string()),
        )
        .child(
            div()
                .text_size(px(24.0))
                .opacity(0.8)
                .child("Keep the camera still"),
        )
        .into_any_element()
}
