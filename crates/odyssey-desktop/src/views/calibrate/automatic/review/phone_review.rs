//! The review of a calibration from a phone: the middle photo with the picked lights, the screen's
//! size and where it will be saved. A typed code comes without a photo.

use std::sync::Arc;

use gpui::{AnyElement, App, Div, Entity, IntoElement as _, ParentElement as _, Styled as _, div};
use odyssey_phone_capture::MARKERS;

use super::notices::save_notices;
use super::result_overlay::{outline_color, result_overlay};
use super::review_step::{saved_as_card, size_card};
use crate::components::ui::{ButtonKind, button};
use crate::components::wizard::{Icon, Tone, status_banner};
use crate::theme::Palette;
use crate::views::calibrate::automatic::hints::{ASSUMED_STRAIGHT, LEAN_LABEL, lean_text};
use crate::views::calibrate::automatic::kind::source_label;
use crate::views::calibrate::automatic::quality::Verdict;
use crate::views::calibrate::automatic::ui::{
    act, amber_alert, details, fact, link_button, step_page,
};
use crate::views::calibrate::automatic::wizard::{PhoneResult, Review, Wizard};

pub(super) fn phone_review(
    p: &Palette,
    wizard: &Entity<Wizard>,
    review: &Review,
    result: &PhoneResult,
    details_open: &Entity<bool>,
    cx: &App,
) -> Div {
    let state = wizard.read(cx);
    let verdict = result.verdict();
    let saving = state.saving;
    let lights = state.phone.as_ref().and_then(|phone| phone.lights.as_ref());
    let has_others = lights.is_some_and(|lights| lights.places.len() > MARKERS);
    let can_correct = result.from_files && has_others && !saving;
    let check = if can_correct {
        "Check that every numbered circle is on a marker. If one is on something else, choose the markers yourself."
    } else if result.from_files {
        "Check that every numbered circle is on a marker. If one is on something else, cover that light and take the photos again."
    } else {
        "Check that every numbered circle is on a marker. If one is on something else, cover that light and take the photos again, or choose the markers yourself on your phone."
    };
    let banner = if result.photo.is_none() {
        status_banner(
            p,
            Tone::Good,
            Icon::Check,
            "The code is right",
            "On your phone, check that every circle is on a marker before you save.",
        )
    } else if verdict == Verdict::Good {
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
    content.extend(can_correct.then(|| {
        let label = "A circle is on the wrong light";
        link_button(
            "correct-markers",
            p,
            label,
            act(wizard, Wizard::open_chooser),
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
            .child(saved_as_card(p, state))
            .into_any_element(),
    );
    content.extend(
        result
            .assumes_straight
            .then(|| amber_alert(p, ASSUMED_STRAIGHT)),
    );
    content.extend(save_notices(p, state, review, cx));
    if let Some(accuracy) = result.accuracy {
        let mut facts = vec![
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
        if !result.assumes_straight {
            facts.push(fact(p, LEAN_LABEL, lean_text(&result.calibration)));
        }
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
            .disabled(saving || !state.can_save())
            .on_click(act(wizard, Wizard::save))
            .into_any_element(),
        ],
    )
}
