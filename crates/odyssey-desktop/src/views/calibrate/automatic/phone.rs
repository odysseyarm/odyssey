//! The Photos step: how to open the page on the phone, how each photo turned out, and a box for
//! the code that the phone shows when it can't reach this computer.

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, FontWeight, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Window, div, px,
};
use odyssey_phone_capture::code::{self, CodeError};
use odyssey_phone_capture::{Picture, Report};

use super::ui::{act, amber_alert, step_page, working_row};
use super::wizard::{Phone, Wizard};
use crate::components::ui::{ButtonKind, button, card};
use crate::components::wizard::{Icon, icon};
use crate::theme::{Palette, palette};

const PLACES: [&str; 3] = ["From the left", "From the middle", "From the right"];

pub(super) struct PhoneStep {
    wizard: Entity<Wizard>,
    code: Entity<InputState>,
    /// What is wrong with the code, until it is changed.
    code_problem: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl PhoneStep {
    pub(super) fn new(wizard: Entity<Wizard>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let code = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.observe(&wizard, |_, _, cx| cx.notify()),
            cx.subscribe(&code, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.code_problem = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.use_code(cx),
                _ => {}
            }),
        ];
        Self {
            wizard,
            code,
            code_problem: None,
            _subscriptions: subscriptions,
        }
    }

    fn use_code(&mut self, cx: &mut Context<Self>) {
        let code = self.code.read(cx).value();
        let used = self
            .wizard
            .update(cx, |wizard, cx| wizard.use_code(&code, cx));
        self.code_problem = used.err().map(code_problem);
        cx.notify();
    }

    fn code_box(&self, p: &Palette, cx: &Context<Self>) -> Div {
        card(p)
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child("If your phone shows a code"),
            )
            .child(div().text_base().text_color(p.fg_muted).child(
                "You only need it if the phone can't connect. You can leave out the spaces.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().min_w(px(0.0)).child(
                            Input::new(&self.code)
                                .id("phone-code")
                                .aria_label("Code from your phone"),
                        ),
                    )
                    .child(
                        button("use-code", "Use code", ButtonKind::Secondary, p)
                            .disabled(self.code.read(cx).value().trim().is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.use_code(cx))),
                    ),
            )
            .children(
                self.code_problem
                    .clone()
                    .map(|problem| div().text_base().text_color(p.danger_ink).child(problem)),
            )
    }
}

/// What to do about a code that can't be used.
fn code_problem(error: CodeError) -> SharedString {
    match error {
        CodeError::Length(length) => {
            let plural = if length == 1 { "" } else { "s" };
            format!(
                "This is {length} character{plural} long. The code on your phone has {}.",
                code::LENGTH
            )
            .into()
        }
        CodeError::Character(character) => {
            format!("A code never has \u{201c}{character}\u{201d} in it. Compare it with the one on your phone.").into()
        }
        CodeError::Newer => {
            "This code needs a newer Odyssey. Update Odyssey on this computer, then calibrate again."
                .into()
        }
        CodeError::Mismatch => {
            "Something in this code is wrong. Compare it with the one on your phone. If they match, the code belongs to another screen or size."
                .into()
        }
    }
}

impl Render for PhoneStep {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let wizard = &self.wizard;
        let state = wizard.read(cx);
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
                content.push(
                    connect(p, phone, state.review.is_some(), state.shows_dots())
                        .into_any_element(),
                );
                if phone.opened {
                    content.push(photos(p, phone).into_any_element());
                }
                // A code can't hold the shape of a projected picture, so the phone shows none.
                if phone.target.picture == Picture::Flat {
                    content.push(self.code_box(p, cx).into_any_element());
                }
                if !state.shows_dots() {
                    footer.push(
                        button("show-dots", "Show the dots again", ButtonKind::Primary, p)
                            .on_click(act(wizard, Wizard::retake_photos))
                            .into_any_element(),
                    );
                }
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
            Some(
                "Turn on all six markers, and turn off other small lights near the screen.".into(),
            ),
            content,
            footer,
        )
    }
}

/// `again` once there is a result, and one of the photos is taken again.
fn connect(p: &Palette, phone: &Phone, again: bool, shows_dots: bool) -> Div {
    let title = if again {
        "On your phone, take any of the photos again"
    } else if phone.opened {
        "Follow the steps on your phone"
    } else if !shows_dots {
        "Show the dots, then scan the code with your phone's camera"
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
    if !phone.opened && !phone.local_urls.is_empty() {
        let muted = || div().text_base().text_color(p.fg_muted);
        col = col
            .child(muted().child("The code opens a page on odysseyarm.com. If your phone has no internet, connect it to the same network as this computer and open this address instead:"))
            .children(phone.local_urls.iter().map(|url| muted().child(url.clone())));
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
