//! The Photos step: how to open the page on the phone, or photos from this computer instead, how
//! each photo turned out, and a box for the code that the phone shows when it can't reach this
//! computer.

use std::sync::Arc;

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, ExternalPaths, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Subscription, Window, div, px,
};
use odyssey_phone_capture::code::{self, CodeError};
use odyssey_phone_capture::{MARKERS, Picture, Report, Unusable};

use super::choose_markers::choose_markers;
use super::ui::{act, amber_alert, open_state, plain_details, step_page, working_row};
use super::wizard::{Files, Found, Pages, Phone, Wizard};
use crate::components::qr::qr_code;
use crate::components::ui::{ButtonKind, button, card};
use crate::components::wizard::{FrameSlot, Icon, icon};
use crate::theme::{Palette, palette};

const PLACES: [&str; 3] = ["From the left", "From the middle", "From the right"];

pub(super) struct PhoneStep {
    wizard: Entity<Wizard>,
    code: Entity<InputState>,
    /// What is wrong with the code, until it is changed.
    code_problem: Option<SharedString>,
    chooser_frame: FrameSlot,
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
            chooser_frame: FrameSlot::default(),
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let no_internet = open_state("no-internet", window, cx);
        let wizard = &self.wizard;
        let state = wizard.read(cx);
        let chooser = state
            .phone
            .as_ref()
            .and_then(|phone| phone.chooser.as_ref());
        let photo = chooser.map(|chooser| Arc::clone(&chooser.image));
        self.chooser_frame.show(photo.as_ref(), window);
        if let Some((phone, chooser)) = state.phone.as_ref().zip(chooser) {
            return choose_markers(p, wizard, phone, chooser);
        }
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
            if let Some(pages) = &phone.pages {
                // The page on the phone still has the photos of the last result.
                let again = state.review.as_ref().is_some_and(
                    |review| matches!(&review.found, Found::Phone(result) if !result.from_files),
                );
                let can_open = pages.website.is_some() || !pages.local.is_empty();
                if again || phone.opened || can_open {
                    let mut connect = connect(p, phone, again, state.shows_dots());
                    if !again && !phone.opened {
                        connect = connect.child(match &pages.website {
                            Some(_) => website(p, pages, &no_internet, cx),
                            None => this_computer(p, pages),
                        });
                    }
                    content.push(connect.into_any_element());
                    if phone.opened {
                        content.push(photos(p, phone).into_any_element());
                    }
                    content.push(or(p).into_any_element());
                }
                content.push(from_computer(p, wizard, phone).into_any_element());
                if !phone.opened && phone.reports.iter().any(Option::is_some) {
                    content.push(photos(p, phone).into_any_element());
                }
                // Only the website's page shows a code. It can't hold the shape of a projected
                // picture.
                if pages.website.is_some() && phone.target.picture == Picture::Flat {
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
    card(p).gap_2().child(
        div()
            .text_xl()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.fg_strong)
            .child(title),
    )
}

/// The code between the dots opens the page on the website. The page on this computer is folded
/// away, because the one on the website takes better photos.
fn website(p: &Palette, pages: &Pages, open: &Entity<bool>, cx: &App) -> Div {
    let page = "The code opens a page on odysseyarm.com that takes the photos.";
    let how = if pages.local.len() == 1 {
        "Connect it to the same network as this computer, then scan this code instead:"
    } else {
        "Connect it to a network that this computer is on, then scan the code for that network instead:"
    };
    let instead = (!pages.local.is_empty()).then(|| {
        let body = vec![
            div().text_base().child(how).into_any_element(),
            local_codes(pages).into_any_element(),
        ];
        let summary = "If your phone has no internet";
        plain_details("no-internet", p, summary, body, open, cx)
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_base().text_color(p.fg_muted).child(page))
        .children(instead)
}

/// The code between the dots opens the page on this computer, over its first network.
fn this_computer(p: &Palette, pages: &Pages) -> Div {
    let muted = |text: &'static str| div().text_base().text_color(p.fg_muted).child(text);
    let same_network = "Connect your phone to the same network as this computer. The code opens a page on this computer that takes the photos.";
    let several = (pages.local.len() > 1).then(|| {
        [
            muted("This computer is on more than one network. If the page doesn't open, scan the code for your phone's network instead:"),
            local_codes(pages),
        ]
    });
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(muted(same_network))
        .children(several.into_iter().flatten())
}

/// The page on this computer, as a code to scan for each network.
fn local_codes(pages: &Pages) -> Div {
    let codes = pages.local.iter().map(|url| {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(qr_code(url))
            .child(url.clone())
    });
    div().flex().flex_wrap().gap_4().children(codes)
}

/// Separates two ways to do the same.
fn or(p: &Palette) -> Div {
    let line = || div().flex_1().h(px(1.0)).bg(p.line);
    div()
        .flex()
        .items_center()
        .gap_3()
        .text_base()
        .text_color(p.fg_muted)
        .child(line())
        .child("or")
        .child(line())
}

/// Takes photos that were copied to this computer, from a dialog or dropped on the card.
fn from_computer(p: &Palette, wizard: &Entity<Wizard>, phone: &Phone) -> Div {
    let accent = p.accent_ink;
    let wizard_for_drop = wizard.clone();
    let muted = |text: &'static str| div().text_base().text_color(p.fg_muted).child(text);
    let problems = phone.unusable.iter().map(unusable);
    let problems = problems.chain(phone.files_problem.clone());
    let to_choose = phone.lights.as_ref().filter(|lights| lights.choose);
    let choose = to_choose.map(|lights| {
        if lights.places.len() > MARKERS {
            "Choose the markers"
        } else {
            "Check the circles again"
        }
    });
    let action = if phone.files == Files::Checking {
        working_row(p, "Checking the photos…")
    } else {
        div()
            .flex()
            .gap_3()
            .child(
                button("choose-photos", "Choose photos", ButtonKind::Secondary, p)
                    .disabled(phone.files == Files::Choosing)
                    .on_click(act(wizard, Wizard::choose_photos)),
            )
            .children(choose.map(|label| {
                button("choose-markers", label, ButtonKind::Secondary, p)
                    .on_click(act(wizard, Wizard::open_chooser))
            }))
    };
    card(p)
        .gap_2()
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(accent))
        .on_drop(move |dropped: &ExternalPaths, _, cx| {
            let paths = dropped.paths().to_vec();
            wizard_for_drop.update(cx, |wizard, cx| wizard.check_photos(paths, cx));
        })
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child("Choose photos from this computer"),
        )
        .child(muted("Take three photos of the dots with your phone's camera app: one from the left, one from the middle and one from the right. Don't zoom, and fit the whole screen and all six markers in each."))
        .child(muted("Copy them to this computer, for example with a USB cable. Then choose them, or drop them here."))
        .child(muted("Photos don't show whether the screen leans, so Odyssey assumes it is straight."))
        .child(action)
        .children(problems.map(|problem| {
            div().text_base().text_color(p.danger_ink).child(problem)
        }))
}

/// What is wrong with files that can't be used, after their names.
fn unusable(files: &Unusable) -> SharedString {
    if files.names.is_empty() {
        return files.problem.clone().into();
    }
    format!("{}: {}", files.names.join(", "), files.problem).into()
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
