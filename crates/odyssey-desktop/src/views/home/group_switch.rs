//! Setup's quick switch between screen groups, for a room with more than one.

use gpui::prelude::FluentBuilder as _;
use gpui::{Context, Div, ParentElement as _, Styled as _, div};
use odyssey_hub_server_interface::ScreenGroup;

use super::{HomeEvent, HomeView};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::theme::Palette;

/// The groups that can be used now. An empty one can't.
fn usable(groups: &[ScreenGroup]) -> impl Iterator<Item = &ScreenGroup> {
    groups.iter().filter(|group| !group.screen_ids.is_empty())
}

impl HomeView {
    /// With one group that has the chosen display there is nothing to choose, so Setup doesn't
    /// mention groups.
    pub(super) fn offers_groups(&self, cx: &Context<Self>) -> bool {
        self.screen_groups.as_ref().is_some_and(|groups| {
            let groups = groups.read(cx);
            groups.tracker().is_some_and(|reply| {
                groups.error().is_some() || usable(&reply.groups).nth(1).is_some()
            })
        }) || self.unfollowed_screen(cx).is_some()
    }

    /// The chosen display's screen, when the tracker doesn't follow it. Zeroing and playing on
    /// that display need a group that has its screen.
    fn unfollowed_screen(&self, cx: &Context<Self>) -> Option<u32> {
        let groups = self.screen_groups.as_ref()?.read(cx);
        let reply = groups.tracker()?;
        let key = self.selection.read(cx).selected_key()?;
        let screen = *self.workspace.read(cx).calibrations.get(&key)?;
        // The hub loads a new calibration a moment after it is saved.
        let known = groups.screens()?.iter().any(|(id, _)| *id == screen);
        let screen = u32::from(screen);
        let followed = reply.groups.iter().any(|group| {
            Some(group.id) == reply.active_group && group.screen_ids.contains(&screen)
        });
        (known && !followed).then_some(screen)
    }

    pub(super) fn group_card(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        if !self.offers_groups(cx) {
            return None;
        }
        let model = self.screen_groups.as_ref()?;
        let groups = model.read(cx);
        let reply = groups.tracker()?.clone();
        let pending = groups.pending();
        let error = groups.error().map(ToOwned::to_owned);
        let in_use = reply
            .groups
            .iter()
            .find(|group| Some(group.id) == reply.active_group);
        // An error already says why the tracker follows nothing.
        let elsewhere = self.unfollowed_screen(cx).filter(|_| error.is_none()).map(|screen| {
            let others: Vec<&str> = usable(&reply.groups)
                .filter(|group| group.screen_ids.contains(&screen))
                .map(|group| group.name.as_str())
                .collect();
            match in_use {
                Some(group) if !others.is_empty() => format!(
                    "The chosen display isn't in {}. To aim at it, select {}.",
                    group.name,
                    others.join(" or ")
                ),
                _ => "The tracker doesn't follow the chosen display, because its screen isn't in a group. Select Manage screens to add it to one.".to_owned(),
            }
        });
        let failed = error.is_some();
        let model = model.clone();
        let choices = usable(&reply.groups).map(|group| {
            let id = group.id;
            let selected = reply.active_group == Some(id);
            let model = model.clone();
            button(
                ("use-screen-group", id as usize),
                group.name.clone(),
                if selected {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                p,
            )
            .small()
            .disabled(pending)
            .on_click(move |_, _, cx| {
                // Selecting the group in use again retries it.
                if !selected || failed {
                    model.update(cx, |groups, cx| groups.activate(id, None, cx));
                }
            })
        });
        Some(
            ui::card(p)
                .gap_3()
                .child(ui::card_title(p, "3. Choose a screen group"))
                .child(div().flex().flex_wrap().gap_2().children(choices))
                .children(in_use.map(|_| {
                    div()
                        .text_sm()
                        .text_color(p.fg_muted)
                        .child("The tracker follows the screens in this group.")
                }))
                .when_some(elsewhere, |card, text| {
                    card.child(div().text_sm().text_color(p.warning_ink).child(text))
                })
                .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
                .child(
                    div().flex().child(
                        button("manage-screens", "Manage screens", ButtonKind::Ghost, p)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Screens))),
                    ),
                ),
        )
    }
}
