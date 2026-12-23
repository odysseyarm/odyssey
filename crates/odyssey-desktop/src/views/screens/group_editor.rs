//! The form that adds a group or changes one: its name, marker power and screens.

use std::collections::BTreeSet;

use gpui::component::Disableable as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, ParentElement as _, Styled as _, Window,
    div, px,
};
use odyssey_common::MarkerPower;
use odyssey_hub_server_interface::ScreenGroup;

use super::ScreensView;
use crate::components::marker_power::{self, marker_power_choice};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::power_of;
use crate::theme::Palette;

pub(super) struct GroupEditor {
    /// `None` while adding a group.
    group: Option<u32>,
    name: Entity<InputState>,
    power: MarkerPower,
    chosen: BTreeSet<u8>,
}

impl GroupEditor {
    pub(super) fn group(&self) -> Option<u32> {
        self.group
    }
}

impl ScreensView {
    /// Opens the form for `group`, or an empty one to add a group.
    pub(super) fn edit_group(
        &mut self,
        group: Option<&ScreenGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel(cx);
        let name = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Living room");
            if let Some(group) = group {
                input.set_value(group.name.clone(), window, cx);
            }
            input
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.editor = Some(GroupEditor {
            group: group.map(|group| group.id),
            name,
            power: group.map_or(MarkerPower::Low, power_of),
            chosen: group
                .into_iter()
                .flat_map(|group| &group.screen_ids)
                .filter_map(|id| u8::try_from(*id).ok())
                .collect(),
        });
        cx.notify();
    }

    /// Opens the form to add a group that starts with `screen`.
    pub(super) fn add_group_with(
        &mut self,
        screen: u8,
        power: MarkerPower,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_group(None, window, cx);
        if let Some(editor) = &mut self.editor {
            editor.power = power;
            editor.chosen.insert(screen);
        }
        // The form opens above the groups, which can be out of view from here.
        self.scroll.set_offset(gpui::Point::default());
    }

    fn save_group(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let (id, name, power) = (
            editor.group,
            editor.name.read(cx).value().to_string(),
            editor.power,
        );
        let chosen = editor.chosen.iter().copied().collect();
        self.groups
            .update(cx, |groups, cx| groups.save(id, name, power, chosen, cx));
    }

    pub(super) fn group_form(
        &self,
        editor: &GroupEditor,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let groups = self.groups.read(cx);
        let pending = groups.pending();
        let error = groups.error().map(ToOwned::to_owned);
        let label = |text: &'static str| {
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child(text)
        };
        let hint = |text: String| div().text_sm().text_color(p.fg_muted).child(text);
        let adding = editor.group.is_none();
        let power = editor.power;
        let markers = if adding {
            let view = cx.entity();
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(label("Marker power"))
                .child(marker_power_choice(p, power, move |power, cx| {
                    view.update(cx, |this, cx| {
                        if let Some(editor) = &mut this.editor
                            && editor.power != power
                        {
                            editor.power = power;
                            editor.chosen.clear();
                            cx.notify();
                        }
                    });
                }))
                .child(hint(
                    "A group has one marker power. You can't change it after you add the group."
                        .into(),
                ))
        } else {
            hint(format!("{}.", marker_power::name(power)))
        };
        let fitting: Vec<u8> = screens
            .iter()
            .filter(|(_, screen_power)| *screen_power == power)
            .map(|(id, _)| *id)
            .collect();
        let choices = if fitting.is_empty() {
            hint(
                "No calibrated screen uses this marker power yet. You can add the group now and its screens later."
                    .into(),
            )
        } else {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .children(fitting.into_iter().map(|id| {
                    Checkbox::new(("screen-group-screen", usize::from(id)))
                        .label(self.workspace.read(cx).screen_name(id, cx))
                        .checked(editor.chosen.contains(&id))
                        .disabled(pending)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(editor) = &mut this.editor {
                                if *checked {
                                    editor.chosen.insert(id);
                                } else {
                                    editor.chosen.remove(&id);
                                }
                                cx.notify();
                            }
                        }))
                }))
        };
        let form = if adding {
            ui::card(p).child(ui::card_title(p, "Add a group"))
        } else {
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(p.line)
                .pt_3()
        };
        form.gap_3()
            .child(
                div().flex().flex_col().gap_2().child(label("Name")).child(
                    div()
                        .w_full()
                        .max_w(px(320.))
                        .child(Input::new(&editor.name)),
                ),
            )
            .child(markers)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(label("Screens"))
                    .child(choices),
            )
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(
                            "screen-group-form-save",
                            if adding { "Add group" } else { "Save group" },
                            ButtonKind::Primary,
                            p,
                        )
                        .small()
                        .disabled(pending)
                        .on_click(cx.listener(|this, _, _, cx| this.save_group(cx))),
                    )
                    .child(
                        button("screen-group-form-cancel", "Cancel", ButtonKind::Ghost, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    .children(
                        editor
                            .group
                            .filter(|_| groups.groups().len() > 1)
                            .map(|id| {
                                button("screen-group-remove", "Remove group", ButtonKind::Ghost, p)
                                    .small()
                                    .disabled(pending)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.cancel(cx);
                                        this.confirming_remove = Some(id);
                                    }))
                            }),
                    ),
            )
    }
}
