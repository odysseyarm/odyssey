//! Shown after a successful save.

use gpui::{App, Div, Entity, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div};

use crate::components::ui::{AlertKind, ButtonKind, alert, button, card};
use crate::components::wizard::{Icon, icon};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::calibrate::automatic::ui::{act, details, fact, step_page};
use crate::views::calibrate::automatic::wizard::Wizard;

pub(in crate::views::calibrate::automatic) fn saved_step(
    p: &Palette,
    wizard: &Entity<Wizard>,
    details_open: &Entity<bool>,
    cx: &App,
) -> Div {
    let state = wizard.read(cx);
    let Some(saved) = state.saved_to.clone() else {
        return div();
    };
    let undo = saved.replaced.is_some().then(|| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .text_base()
            .child(div().min_w_0().child(format!(
                "This replaced an earlier calibration of {}.",
                screen_label(saved.screen_id)
            )))
            .child(
                button("undo-save", "Undo", ButtonKind::Secondary, p)
                    .disabled(state.saving)
                    .on_click(act(wizard, Wizard::undo_save)),
            )
            .into_any_element()
    });
    let undo_error = state.save_error.as_deref().map(|error| {
        alert(
            AlertKind::Danger,
            p,
            div().text_base().child(format!(
                "Couldn't put back the earlier calibration. Try again. ({error})"
            )),
        )
        .into_any_element()
    });
    let screen = screen_label(saved.screen_id);
    let ready = match &saved.group {
        Some(Ok(group)) => format!("{screen} is in {group} and ready to use."),
        _ => format!("{screen} is ready to use."),
    };
    let misplaced = saved.group.and_then(Result::err).map(|error| {
        alert(
            AlertKind::Warning,
            p,
            div().child(format!(
                "The calibration is saved, but {screen} didn't go to the group you chose. {error} You can change its group on Screens."
            )),
        )
        .into_any_element()
    });
    step_page(
        p,
        "Calibration saved",
        Some(ready.into()),
        misplaced
            .into_iter()
            .chain([alert(
                AlertKind::Success,
                p,
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .px_6()
                    .py_8()
                    .text_center()
                    .child(icon(Icon::Check, 64.0, p.success_ink))
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("All done"),
                    )
                    .child(
                        div()
                            .text_base()
                            .child("Odyssey starts using the new calibration within 2 seconds."),
                    ),
            )
            .into_any_element()])
            .chain(undo)
            .chain(undo_error)
            .chain([
                card(p)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .px_5()
                    .py_4()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .text_base()
                            .text_color(p.fg)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .child("Recommended:"),
                            )
                            .child("Zero your tracker again after calibrating a screen."),
                    )
                    .child(
                        button("go-to-zero", "Zero tracker", ButtonKind::Secondary, p)
                            .on_click(act(wizard, Wizard::go_home)),
                    )
                    .into_any_element(),
                details(
                    "saved-details",
                    p,
                    "Details",
                    vec![fact(p, "Saved to", saved.path)],
                    details_open,
                    cx,
                )
                .into_any_element(),
            ])
            .collect(),
        vec![
            button(
                "another",
                "Calibrate another screen",
                ButtonKind::Secondary,
                p,
            )
            .on_click(act(wizard, Wizard::calibrate_another))
            .into_any_element(),
            button("done", "Done", ButtonKind::Primary, p)
                .on_click(act(wizard, |_, cx| Wizard::exit(cx)))
                .into_any_element(),
        ],
    )
}
