//! The form that groups screens, or changes a name and which screens are in a group.

use std::collections::BTreeSet;

use gpui::component::Disableable as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, ParentElement as _, Styled as _, Window,
    div, px,
};
use odyssey_common::MarkerPower;
use odyssey_hub_common::config::screens_label;
use odyssey_hub_server_interface::ScreenGroup;

use super::ScreensView;
use crate::components::marker_power;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::{given_name, power_of, screens_of};
use crate::theme::Palette;

pub(super) struct GroupEditor {
    /// `None` while grouping screens.
    group: Option<u32>,
    name: Entity<InputState>,
    /// The screens to choose from. Empty when only the name can change.
    screens: Vec<(u8, MarkerPower)>,
    chosen: BTreeSet<u8>,
}

impl GroupEditor {
    pub(super) fn group(&self) -> Option<u32> {
        self.group
    }

    /// Whether `power` goes with the screens chosen so far. They share one exposure.
    fn fits(&self, power: MarkerPower) -> bool {
        self.screens
            .iter()
            .filter(|(id, _)| self.chosen.contains(id))
            .all(|(_, chosen)| *chosen == power)
    }
}

/// The screens that can go together with another one: those whose marker power is on more than one
/// line of the page.
pub(super) fn groupable(
    screens: &[(u8, MarkerPower)],
    groups: &[ScreenGroup],
) -> Vec<(u8, MarkerPower)> {
    let several = |power: MarkerPower| {
        groups
            .iter()
            .filter(|group| power_of(group) == power && !group.screen_ids.is_empty())
            .nth(1)
            .is_some()
    };
    screens
        .iter()
        .filter(|(_, power)| several(*power))
        .copied()
        .collect()
}

impl ScreensView {
    /// Opens the form for `group`, or the one that groups screens.
    pub(super) fn edit_group(
        &mut self,
        group: Option<&ScreenGroup>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel(cx);
        let groups = self.groups.read(cx);
        let screens = groups.screens().unwrap_or_default();
        let screens = match group {
            None => groupable(&screens, groups.groups()),
            Some(group) if group.screen_ids.len() == 1 => Vec::new(),
            Some(group) => screens
                .into_iter()
                .filter(|(_, power)| *power == power_of(group))
                .collect(),
        };
        let chosen: BTreeSet<u8> = match (group, &*screens) {
            (Some(group), _) => screens_of(group).into_iter().collect(),
            // Two screens leave nothing to choose.
            (None, [(first, _), (second, _)]) => [*first, *second].into(),
            (None, _) => BTreeSet::new(),
        };
        let name = cx.new(|cx| {
            let unnamed = group.map_or("Optional".to_owned(), |group| {
                screens_label(&screens_of(group))
            });
            let mut input = InputState::new(window, cx).placeholder(unnamed);
            if let Some(name) = group.and_then(given_name) {
                input.set_value(name.to_owned(), window, cx);
            }
            input
        });
        if group.is_some() {
            name.update(cx, |input, cx| input.focus(window, cx));
        }
        self.editor = Some(GroupEditor {
            group: group.map(|group| group.id),
            name,
            screens,
            chosen,
        });
        cx.notify();
    }

    fn save_group(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let id = editor.group;
        let name = editor.name.read(cx).value().to_string();
        let chosen = editor.chosen.iter().copied().collect();
        self.groups
            .update(cx, |groups, cx| groups.save(id, name, chosen, cx));
    }

    pub(super) fn group_form(&self, editor: &GroupEditor, p: &Palette, cx: &Context<Self>) -> Div {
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
        let adding = editor.group.is_none();
        let mixed = editor
            .screens
            .iter()
            .any(|(_, power)| *power != editor.screens[0].1);
        let choices = (!editor.screens.is_empty()).then(|| {
            let boxes = editor.screens.iter().map(|&(id, power)| {
                let mut name = self.workspace.read(cx).screen_name(id, cx);
                if mixed {
                    name = format!("{name} · {}", marker_power::name(power));
                }
                let elsewhere = groups.group_with(id).filter(|group| {
                    Some(group.id) != editor.group && group.screen_ids.len() > 1
                });
                if let Some(group) = elsewhere {
                    name = format!("{name} · Leaves {}", group.name);
                }
                Checkbox::new(("screen-group-screen", usize::from(id)))
                    .label(name)
                    .checked(editor.chosen.contains(&id))
                    .disabled(pending || !editor.fits(power))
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
            });
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(label("Screens"))
                .children(boxes)
                .child(div().text_sm().text_color(p.fg_muted).child(
                    "A tracker on a group can aim at every screen in it. Arrange the markers differently on each screen, so that the tracker can tell them apart. All of them need the same marker power.",
                ))
        });
        let name = div().flex().flex_col().gap_2().child(label("Name")).child(
            div()
                .w_full()
                .max_w(px(320.))
                .child(Input::new(&editor.name)),
        );
        let form = if adding {
            ui::card(p).child(ui::card_title(p, "Group screens"))
        } else {
            div()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(p.line)
                .pt_3()
        };
        form.gap_3()
            .children(choices)
            .child(name)
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(
                            "screen-group-form-save",
                            if adding { "Group screens" } else { "Save" },
                            ButtonKind::Primary,
                            p,
                        )
                        .small()
                        .disabled(pending || (adding && editor.chosen.len() < 2))
                        .on_click(cx.listener(|this, _, _, cx| this.save_group(cx))),
                    )
                    .child(
                        button("screen-group-form-cancel", "Cancel", ButtonKind::Ghost, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use odyssey_common::MarkerPower::{High, Low};
    use odyssey_hub_server_interface::{MarkerPower as Wire, ScreenGroup};

    use super::groupable;

    #[test]
    fn only_screens_with_a_partner_can_be_grouped() {
        let group = |power: Wire, screen_ids: &[u32]| ScreenGroup {
            power: power.into(),
            screen_ids: screen_ids.to_vec(),
            ..ScreenGroup::default()
        };
        let screens = [(0, Low), (1, Low), (2, High)];
        let apart = [
            group(Wire::Low, &[0]),
            group(Wire::Low, &[1]),
            group(Wire::High, &[2]),
        ];
        assert_eq!(groupable(&screens, &apart), [(0, Low), (1, Low)]);
        let together = [group(Wire::Low, &[0, 1]), group(Wire::High, &[2])];
        assert_eq!(groupable(&screens, &together), []);
    }
}
