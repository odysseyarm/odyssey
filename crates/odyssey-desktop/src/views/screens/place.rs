//! The menu that puts a screen in another group, and the message that offers to undo it.

use gpui::component::button::Button;
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{Disableable as _, Sizable as _};
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, ParentElement as _, SharedString,
    Styled as _, div, px,
};
use odyssey_common::MarkerPower;

use super::ScreensView;
use crate::components::ui::{ButtonKind, button};
use crate::screen_groups::{Placed, ScreenGroups, fitting, has_screen};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

impl ScreensView {
    /// **Add to group** for a screen in no group, and **Move to** for one in `from`. It lists the
    /// groups with the screen's marker power that don't have it yet. `None` when a screen can't move
    /// anywhere. A screen in no group can also start a new one.
    pub(super) fn place_menu(
        &self,
        screen: u8,
        power: MarkerPower,
        from: Option<u32>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let groups = self.groups.read(cx);
        let choices: Vec<(u32, SharedString)> = fitting(groups.groups(), power)
            .filter(|group| !has_screen(group, screen))
            .map(|group| (group.id, group.name.clone().into()))
            .collect();
        if from.is_some() && choices.is_empty() {
            return None;
        }
        // A screen in several groups has one menu in each.
        let id = format!("screen-place-{screen}-{}", from.unwrap_or(0));
        let view = cx.entity();
        Some(
            Button::new(SharedString::from(id))
                .label(if from.is_some() {
                    "Move to"
                } else {
                    "Add to group"
                })
                .dropdown_caret(true)
                .outline()
                .xsmall()
                .h(px(27.))
                .px_3()
                .rounded(px(999.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg)
                .border_color(p.line_strong)
                .bg(p.surface)
                .disabled(groups.pending() || self.form_open())
                .dropdown_menu(move |menu, _, _| {
                    let menu = choices.iter().fold(menu, |menu, (to, name)| {
                        let (view, to) = (view.clone(), *to);
                        menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                this.groups.update(cx, |groups, cx| {
                                    groups.place(Placed { screen, from, to }, cx);
                                });
                            });
                        }))
                    });
                    let menu = menu.scrollable(true).max_h(px(320.));
                    if from.is_some() {
                        return menu;
                    }
                    let menu = if choices.is_empty() {
                        menu
                    } else {
                        menu.separator()
                    };
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new("New group").on_click(move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.add_group_with(screen, power, window, cx);
                            });
                        }),
                    )
                })
                .into_any_element(),
        )
    }

    /// Says which screen just left the group `from`, or left the unused screens, and offers to undo
    /// it. It shows where the menu was.
    pub(super) fn placed_notice(
        &self,
        from: Option<u32>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let groups = self.groups.read(cx);
        let placed = groups.placed().filter(|placed| placed.from == from)?;
        let to = groups.groups().iter().find(|group| group.id == placed.to)?;
        let verb = if from.is_some() { "Moved" } else { "Added" };
        Some(
            div()
                .flex()
                .items_center()
                .gap_3()
                .border_t_1()
                .border_color(p.line)
                .pt_3()
                .text_sm()
                .child(div().flex_1().min_w_0().child(format!(
                    "{verb} {} to {}.",
                    screen_label(placed.screen),
                    to.name
                )))
                .child(
                    button("screen-group-undo-place", "Undo", ButtonKind::Secondary, p)
                        .small()
                        .disabled(groups.pending() || self.form_open())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.groups.update(cx, ScreenGroups::undo_place);
                        })),
                ),
        )
    }
}
