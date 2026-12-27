//! Setup's "measure the size by hand" section: the invitation under the size
//! question, the result in use, and the shared helper ([`HandMeasure`]) while it
//! is open.
//!
//! It sits under the size question so anyone who doubts the size sees it, and
//! asks for more when the display reported nothing usable.

use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, Window, div,
};

use super::hand_measure::{HandMeasure, agreement_note, frame, prompt, width_words};
use super::kind::{DisplayKind, SizeOrigin};
use super::reference::{Method, Reference};
use super::ui::{act, link_button};
use super::wizard::Wizard;
use crate::components::wizard::{Icon, icon, with_alpha};
use crate::theme::{Palette, palette};

pub(super) struct ReferenceHelper {
    wizard: Entity<Wizard>,
    measure: Entity<HandMeasure>,
    _subscriptions: Vec<Subscription>,
}

impl ReferenceHelper {
    pub(super) fn new(wizard: Entity<Wizard>, cx: &mut Context<Self>) -> Self {
        let measure = wizard.read(cx).measure.clone();
        let subscriptions = vec![
            cx.observe(&wizard, |this, wizard, cx| {
                // The kind or the finding may change while the helper is open.
                let panel = wizard.read(cx).panel_size_m();
                this.measure
                    .update(cx, |measure, cx| measure.set_panel(panel, cx));
                cx.notify();
            }),
            cx.observe(&measure, |_, _, cx| cx.notify()),
        ];
        Self {
            wizard,
            measure,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for ReferenceHelper {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let (reference, key, finding, projected, panel) = {
            let wizard = self.wizard.read(cx);
            (
                // A size typed afterwards is used instead of the measurement.
                wizard
                    .reference()
                    .filter(|_| wizard.size_origin() == Some(SizeOrigin::Reference)),
                wizard.selected_monitor(),
                wizard.finding.clone(),
                wizard.kind() == DisplayKind::Projector,
                wizard.panel_size_m(),
            )
        };
        let (open, shown) = {
            let measure = self.measure.read(cx);
            (measure.is_open(), measure.is_shown())
        };

        let body = if open {
            None
        } else {
            match (reference, &key) {
                (Some(reading), Some(key)) => Some(measured(
                    p,
                    &self.wizard,
                    reading,
                    (key.width, key.height),
                    panel,
                )),
                _ => finding.map(|finding| invite(p, &self.wizard, projected, finding.is_found())),
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(body)
            .children(shown.then(|| self.measure.clone()))
    }
}

/// The invitation: always there for a flat screen or a projector, louder for a
/// projector or a display that reported no usable size.
fn invite(p: &Palette, wizard: &Entity<Wizard>, projected: bool, found: bool) -> AnyElement {
    let silent = projected || !found;
    let (title, detail) = if projected {
        (
            "Measure the picture by hand",
            "For a more accurate size, measure the picture with a tape measure or a credit card. It takes about a minute.",
        )
    } else if silent {
        (
            "Measure the screen by hand",
            "The TV didn't report a size Odyssey can use. For a more accurate result, measure the screen with a tape measure or a credit card. It takes about a minute.",
        )
    } else {
        (
            "Check the size by hand",
            "To make sure the TV's size is right, measure the screen with a tape measure or a credit card. It takes about a minute.",
        )
    };
    let wizard = wizard.clone();
    prompt(p, title, detail, silent, move |method, cx| {
        wizard.update(cx, |wizard, cx| wizard.open_helper(method, cx));
    })
}

/// The result in use, with a way to redo or drop it.
fn measured(
    p: &Palette,
    wizard: &Entity<Wizard>,
    reading: Reference,
    (width, height): (u32, u32),
    panel: Option<[f64; 2]>,
) -> AnyElement {
    let size = reading.size_m(width, height);
    let how = match reading.method {
        Method::Tape => "tape measure",
        Method::Card => "credit card",
    };
    let note = agreement_note(panel, size).map(|(text, warn)| {
        div()
            .text_base()
            .text_color(if warn { p.warning_ink } else { p.fg_muted })
            .child(text)
    });
    let method = reading.method;
    frame(with_alpha(p.success, 0.4), p.success_soft)
        .gap_2()
        .child(
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(div().mt_0p5().child(icon(Icon::Check, 24.0, p.success_ink)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_strong)
                                .child(format!(
                                    "Using your {how} measurement: {}.",
                                    width_words(size)
                                )),
                        )
                        .children(note),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_4()
                .child(link_button(
                    "helper-again",
                    p,
                    "Measure again",
                    act(wizard, move |wizard, cx| wizard.open_helper(method, cx)),
                ))
                .child(link_button(
                    "helper-drop",
                    p,
                    "Don't use it",
                    act(wizard, Wizard::clear_reference),
                )),
        )
        .into_any_element()
}
