//! What Screens says about trackers: how many follow a group, and which ones need attention.
//! Devices has the trackers themselves.

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, IntoElement as _, ParentElement as _, Styled as _, div};

use super::{ScreensEvent, ScreensView};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;
use crate::views::name_some;

fn count_label(trackers: usize, own_exposure: usize) -> String {
    let who = match trackers {
        0 => return "No connected tracker uses this group.".to_owned(),
        1 => "1 tracker uses this group".to_owned(),
        _ => format!("{trackers} trackers use this group"),
    };
    match (trackers, own_exposure) {
        (_, 0) => format!("{who}."),
        (1, _) => format!("{who}, with its own exposure."),
        (_, 1) => format!("{who}, 1 with its own exposure."),
        _ => format!("{who}, {own_exposure} with their own exposure."),
    }
}

fn line(p: &Palette, text: String) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .text_sm()
        .text_color(p.fg_muted)
        .child(text)
}

impl ScreensView {
    /// How many connected trackers use `group`, and the way to them on Devices.
    pub(super) fn followers(&self, group: u32, p: &Palette, cx: &mut Context<Self>) -> Div {
        let groups = self.groups.read(cx);
        let followers: Vec<[u8; 6]> = groups
            .views()
            .filter(|(_, reply)| reply.active_group == Some(group))
            .map(|(uuid, _)| uuid)
            .collect();
        let own = followers
            .iter()
            .filter(|uuid| groups.exposure_override(**uuid).is_some())
            .count();
        // One tracker's settings are the whole answer. More of them need the list.
        let event = match followers[..] {
            [] => None,
            [uuid] => Some(ScreensEvent::Tracker(uuid)),
            _ => Some(ScreensEvent::Devices(Some(group))),
        };
        line(p, count_label(followers.len(), own)).children(event.map(|event| {
            button(
                ("screen-group-trackers", group as usize),
                "Show on Devices",
                ButtonKind::Ghost,
                p,
            )
            .small()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(event)))
        }))
    }

    /// The trackers that stay on `group` when everyone else switches, and the way back.
    pub(super) fn own_followers(
        &self,
        group: u32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let groups = self.groups.read(cx);
        let text = match groups.own_followers(group).len() {
            0 => return None,
            1 => "1 tracker always uses this group.".to_owned(),
            count => format!("{count} trackers always use this group."),
        };
        let busy = groups.pending() || self.form_open();
        Some(
            line(p, text).child(
                button(
                    ("screen-group-release", group as usize),
                    "Same as everyone",
                    ButtonKind::Ghost,
                    p,
                )
                .small()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.groups
                        .update(cx, |groups, cx| groups.release(group, cx));
                })),
            ),
        )
    }

    /// Trackers that follow no group, whose group couldn't be read, or that keep one exposure.
    pub(super) fn tracker_warnings(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups = self.groups.read(cx);
        // Without a screen there is nothing to follow, and the cards say to add one.
        if groups
            .groups()
            .iter()
            .all(|group| group.screen_ids.is_empty())
        {
            return Vec::new();
        }
        let devices = &self.hub.read(cx).devices;
        let label = |device| crate::views::device_label_in(device, devices);
        let mut warnings = Vec::new();

        let mut lost = Vec::new();
        let mut one_exposure = Vec::new();
        let mut reasons = BTreeSet::new();
        let mut unread = Vec::new();
        for device in devices {
            if groups.view_failed(device.uuid) {
                unread.push(label(device));
            }
            let Some(reply) = groups.view(device.uuid) else {
                continue;
            };
            if reply.active_group.is_none() {
                lost.push(label(device));
                reasons.extend(reply.apply_error.clone());
            }
            if !reply.presets_supported && groups.groups().len() > 1 {
                one_exposure.push(label(device));
            }
        }
        if !lost.is_empty() {
            let names: Vec<&str> = lost.iter().map(String::as_str).collect();
            let verb = if lost.len() == 1 { "isn't" } else { "aren't" };
            warnings.push(
                ui::alert(
                    AlertKind::Warning,
                    p,
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(format!("{} {verb} following a group.", name_some(&names)))
                        .children(reasons)
                        .child(
                            div().flex().child(
                                button(
                                    "screens-lost-trackers",
                                    "Choose a group on Devices",
                                    ButtonKind::Secondary,
                                    p,
                                )
                                .small()
                                .on_click(cx.listener(
                                    |_, _, _, cx| {
                                        cx.emit(ScreensEvent::Devices(None));
                                    },
                                )),
                            ),
                        ),
                )
                .into_any_element(),
            );
        }
        if !unread.is_empty() {
            let names: Vec<&str> = unread.iter().map(String::as_str).collect();
            let verb = if unread.len() == 1 { "uses" } else { "use" };
            warnings.push(
                ui::alert(
                    AlertKind::Warning,
                    p,
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(format!(
                            "Couldn't read which group {} {verb}.",
                            name_some(&names)
                        ))
                        .child(
                            button(
                                "screen-groups-reload",
                                "Try again",
                                ButtonKind::Secondary,
                                p,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.groups.update(cx, ScreenGroups::retry);
                            })),
                        ),
                )
                .into_any_element(),
            );
        }
        if !one_exposure.is_empty() {
            let names: Vec<&str> = one_exposure.iter().map(String::as_str).collect();
            let verb = if one_exposure.len() == 1 {
                "keeps"
            } else {
                "keep"
            };
            warnings.push(ui::alert(
                AlertKind::Warning,
                p,
                div().child(format!(
                    "{} {verb} the same exposure in every group. Check Devices for a firmware update. Until then, use the same marker power on every screen you want to track.",
                    name_some(&names)
                )),
            ).into_any_element());
        }
        warnings
    }

    /// Which tracker checks the screens, when that isn't plain.
    pub(super) fn chosen_tracker(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let device = self
            .selected_tracker(cx)
            .filter(|device| device.events_connected)?;
        (self.groups.read(cx).views().count() > 1).then(|| {
            let label = crate::views::device_label_in(&device, &self.hub.read(cx).devices);
            div().text_sm().text_color(p.fg_muted).child(format!(
                "Check screens uses {label}, the tracker chosen in Setup."
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::count_label;

    #[test]
    fn a_group_counts_its_trackers_and_the_ones_with_their_own_exposure() {
        for (trackers, own, label) in [
            (0, 0, "No connected tracker uses this group."),
            (1, 0, "1 tracker uses this group."),
            (1, 1, "1 tracker uses this group, with its own exposure."),
            (12, 0, "12 trackers use this group."),
            (
                12,
                1,
                "12 trackers use this group, 1 with its own exposure.",
            ),
            (
                12,
                2,
                "12 trackers use this group, 2 with their own exposure.",
            ),
        ] {
            assert_eq!(count_label(trackers, own), label);
        }
    }
}
