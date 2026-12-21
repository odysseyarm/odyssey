//! Front view of where a tracker sits relative to the sights, drawn from its sight offset.

use gpui::{Div, FontWeight, ParentElement as _, Styled as _, div, px};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;

use crate::theme::{Palette, RADIUS, RADIUS_SM};

/// A tracker farther from the sights than this is more likely a bad calibration than a mount.
const PLAUSIBLE_M: f32 = 0.15;
const SKETCH_PX: f32 = 96.0;
const PX_PER_M: f32 = 500.0;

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

/// Sketches the tracker against the sights. `None` draws the position the hub assumes.
pub(crate) fn sight_offset(p: &Palette, origin_m: Option<[f32; 2]>) -> Div {
    let [x, y] = origin_m.unwrap_or_else(|| DEFAULT_SIGHT_ORIGIN.xy().into());
    let (across, height) = position([x, y]);
    let (status, ink) = match origin_m {
        None => ("Assumed, not measured yet", p.fg_muted),
        Some(_) if x.hypot(y) > PLAUSIBLE_M => (
            "Farther than most mounts. Check the sight offset if this looks wrong.",
            p.warning_ink,
        ),
        Some(_) => ("Calibrated", p.success_ink),
    };
    // The sketch clamps so a far tracker still lands inside the frame; the text stays exact.
    let center = |m: f32| px(SKETCH_PX / 2.0 - (m * PX_PER_M).clamp(-36.0, 36.0));
    let sketch = div()
        .relative()
        .flex_none()
        .size(px(SKETCH_PX))
        .rounded(px(RADIUS))
        .border_1()
        .border_color(p.line)
        .child(
            div()
                .absolute()
                .left(px(SKETCH_PX / 2.0 - 10.0))
                .top(px(SKETCH_PX / 2.0 - 10.0))
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(p.fg_muted)
                .child(div().size(px(4.)).rounded_full().bg(p.fg_muted)),
        )
        .child(
            div()
                .absolute()
                .left(center(x) - px(10.))
                .top(center(y) - px(7.))
                .w(px(20.))
                .h(px(14.))
                .rounded(px(RADIUS_SM))
                .border_2()
                .border_color(p.accent_ink),
        );
    div().flex().items_center().gap_3().child(sketch).child(
        div()
            .flex_1()
            .min_w_0()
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
            .child(div().text_color(p.fg_muted).child(
                "Looking toward the screen. The ring is your sights and the box is the tracker.",
            ))
            .child(across)
            .child(height)
            .child(div().text_color(ink).child(status)),
    )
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
