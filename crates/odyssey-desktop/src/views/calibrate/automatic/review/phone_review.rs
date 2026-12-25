//! The review of a calibration from a phone: the middle photo with the picked lights, the screen's
//! size and where it will be saved. A typed code comes without a photo.

use std::sync::Arc;

use gpui::{AnyElement, App, Div, Entity, IntoElement as _, ParentElement as _, Styled as _, div};

use super::notices::{replaces_notice, save_error, undone_notice};
use super::result_overlay::{outline_color, result_overlay};
use super::review_step::{saved_as_card, size_card};
use crate::components::ui::{ButtonKind, button};
use crate::components::wizard::{Icon, Tone, status_banner};
use crate::theme::Palette;
use crate::views::calibrate::automatic::kind::source_label;
use crate::views::calibrate::automatic::quality::Verdict;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::calibrate::automatic::ui::{act, details, fact, step_page};
use crate::views::calibrate::automatic::wizard::{PhoneResult, Wizard};

/// Up to this expected error of the least certain marker, in meters, a calibration is good.
/// The solver refuses anything above 4 mm.
const GOOD_M: f64 = 0.003;

pub(in crate::views::calibrate::automatic) fn phone_review(
    p: &Palette,
    wizard: &Entity<Wizard>,
    result: &PhoneResult,
    details_open: &Entity<bool>,
    cx: &App,
) -> Div {
    let state = wizard.read(cx);
    let good = result.accuracy.is_none_or(|a| a.error_m <= GOOD_M);
    let screen = screen_label(state.screen_id());
    let saving = state.saving;
    let check = "Check that every numbered circle is on a marker. If one is on something else, cover that light and take the photos again, or choose the markers yourself on your phone.";
    let banner = if result.photo.is_none() {
        status_banner(
            p,
            Tone::Good,
            Icon::Check,
            "The code is right",
            "On your phone, check that every circle is on a marker before you save.",
        )
    } else if good {
        status_banner(p, Tone::Good, Icon::Check, "Calibration looks good", check)
    } else {
        status_banner(
            p,
            Tone::Attention,
            Icon::Warning,
            "Calibration could be more accurate",
            format!(
                "Take the photos again from closer, so the screen fills more of each one. {check}"
            ),
        )
    };
    let verdict = if good { Verdict::Good } else { Verdict::Fair };
    let mut content: Vec<AnyElement> = vec![banner.into_any_element()];
    content.extend(result.photo.as_ref().map(|photo| {
        result_overlay(
            p,
            Arc::clone(&photo.image),
            photo.width,
            photo.height,
            photo.screen_quad,
            photo.markers,
            outline_color(p, verdict),
        )
        .into_any_element()
    }));
    content.push(
        div()
            .grid()
            .grid_cols(2)
            .gap_3()
            .child(size_card(
                p,
                result.size_m,
                result.size_m[0].hypot(result.size_m[1]) / 0.0254,
                source_label(
                    odyssey_autocalib::session::SizeSource::KnownDimensions,
                    result.size_origin,
                ),
            ))
            .child(saved_as_card(p, state, cx))
            .into_any_element(),
    );
    if let Some(undone) = state.undone {
        content.push(undone_notice(p, undone).into_any_element());
    } else if state.replaces() {
        content.push(replaces_notice(p, &screen).into_any_element());
    }
    if let Some(error) = state.save_error.as_deref() {
        content.push(save_error(p, error).into_any_element());
    }
    if let Some(accuracy) = result.accuracy {
        let facts = vec![
            fact(
                p,
                "Expected marker accuracy",
                format!("{:.1} mm", accuracy.error_m * 1e3),
            ),
            fact(
                p,
                "Angle between the outer photos",
                format!("{:.0}°", accuracy.spread_deg),
            ),
            fact(
                p,
                "Typical difference between the photos",
                format!("{:.2} pixels", accuracy.rms_px),
            ),
        ];
        let details = details("review-details", p, "Details", facts, details_open, cx);
        content.push(details.into_any_element());
    }
    step_page(
        p,
        "Check the result",
        Some(match result.photo {
            Some(_) => "This is what your photos show.".into(),
            None => "Your phone measured the screen.".into(),
        }),
        content,
        vec![
            button("redo", "Take photos again", ButtonKind::Secondary, p)
                .disabled(saving)
                .on_click(act(wizard, Wizard::retake_photos))
                .into_any_element(),
            button(
                "save",
                if saving {
                    "Saving…"
                } else {
                    "Save calibration"
                },
                ButtonKind::Primary,
                p,
            )
            .disabled(saving)
            .on_click(act(wizard, Wizard::save))
            .into_any_element(),
        ],
    )
}
