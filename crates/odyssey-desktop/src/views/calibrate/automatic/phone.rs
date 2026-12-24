//! The Photos step: what to do on the phone, and how each photo turned out.

use gpui::{
    AnyElement, Div, Entity, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div,
};
use odyssey_phone_capture::Report;

use super::ui::{act, amber_alert, step_page, working_row};
use super::wizard::{Phone, Wizard};
use crate::components::ui::{ButtonKind, button, card};
use crate::components::wizard::{Icon, icon};
use crate::theme::Palette;

const PLACES: [&str; 3] = ["From the left", "From the middle", "From the right"];

pub(super) fn phone_step(p: &Palette, wizard: &Entity<Wizard>, state: &Wizard) -> Div {
    let mut content: Vec<AnyElement> = Vec::new();
    let mut footer = vec![
        button("back", "Back", ButtonKind::Secondary, p)
            .on_click(act(wizard, Wizard::leave_photos))
            .into_any_element(),
    ];
    if let Some(phone) = &state.phone {
        if let Some(problem) = &phone.problem {
            content.push(amber_alert(p, problem.clone()));
        }
        if phone.url.is_some() {
            content.push(connect(p, phone, state.phone_result.is_some()).into_any_element());
            content.push(photos(p, phone).into_any_element());
        } else if phone.problem.is_none() {
            content.push(working_row(p, "Getting ready…").into_any_element());
        } else {
            footer.push(
                button("try-again", "Try again", ButtonKind::Primary, p)
                    .on_click(act(wizard, Wizard::begin_phone))
                    .into_any_element(),
            );
        }
    }
    step_page(
        p,
        "Take photos with your phone",
        Some("Turn on all six markers, and turn off other small lights near the screen.".into()),
        content,
        footer,
    )
}

/// `again` once there is a result, and one of the photos is taken again.
fn connect(p: &Palette, phone: &Phone, again: bool) -> Div {
    let title = if again {
        "On your phone, take any of the photos again"
    } else if phone.opened {
        "Follow the steps on your phone"
    } else {
        "Scan the code on the screen with your phone's camera"
    };
    let mut col = card(p).gap_2().child(
        div()
            .text_xl()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.fg_strong)
            .child(title),
    );
    if let Some(url) = phone.url.clone().filter(|_| !phone.opened) {
        col = col
            .child(
                div()
                    .text_base()
                    .text_color(p.fg_muted)
                    .child("If it doesn't open, make sure the phone is on the same network as this computer. A firewall on this computer can block it too."),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(format!("Or enter this address in the phone's browser: {url}")),
            );
    }
    col
}

fn photos(p: &Palette, phone: &Phone) -> Div {
    let rows = PLACES
        .into_iter()
        .zip(&phone.reports)
        .map(|(place, report)| {
            let (glyph, ink) = match report {
                None => (Icon::Camera, p.fg_faint),
                Some(Report { problem: None, .. }) => (Icon::Check, p.success_ink),
                Some(_) => (Icon::Warning, p.warning_ink),
            };
            let problem = report.as_ref().and_then(|report| report.problem.clone());
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(icon(glyph, 24.0, ink))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_lg()
                        .text_color(p.fg_strong)
                        .child(place)
                        .children(
                            problem.map(|text| div().text_base().text_color(p.fg).child(text)),
                        ),
                )
        });
    card(p).gap_3().children(rows)
}
