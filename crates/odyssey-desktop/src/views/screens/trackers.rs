//! What Screens says about trackers: how many follow a group, and which ones need attention.
//! Devices has the trackers themselves.

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, IntoElement as _, ParentElement as _, Styled as _, div};

use super::{ScreensEvent, ScreensView};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;
use crate::views::name_some;

/// `12 trackers, 2 with their own exposure`.
fn count_label(trackers: usize, own_exposure: usize) -> String {
    match (trackers, own_exposure) {
        (1, 0) => "1 tracker".to_owned(),
        (1, _) => "1 tracker, with its own exposure".to_owned(),
        (_, 0) => format!("{trackers} trackers"),
        (_, 1) => format!("{trackers} trackers, 1 with its own exposure"),
        _ => format!("{trackers} trackers, {own_exposure} with their own exposure"),
    }
}

impl ScreensView {
    /// How many connected trackers follow `group`, as the way to them on Devices.
    pub(super) fn follower_count(
        &self,
        group: u32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let groups = self.groups.read(cx);
        let followers: Vec<[u8; 6]> = groups
            .views()
            .filter(|(_, reply)| reply.active_group == Some(group))
            .map(|(uuid, _)| uuid)
            .collect();
        if followers.is_empty() {
            return div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("No trackers")
                .into_any_element();
        }
        let own = followers
            .iter()
            .filter(|uuid| groups.exposure_override(**uuid).is_some())
            .count();
        let label = count_label(followers.len(), own);
        // One tracker's settings are the whole answer. More of them need the list.
        let event = match followers[..] {
            [uuid] => ScreensEvent::Tracker(uuid),
            _ => ScreensEvent::Devices(Some(group)),
        };
        div()
            .flex()
            .child(
                button(
                    ("screen-group-trackers", group as usize),
                    label,
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(event))),
            )
            .into_any_element()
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

    /// Which tracker the groups' buttons act on, when that isn't plain.
    pub(super) fn chosen_tracker(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(p.fg_muted);
        let Some(device) = self
            .selected_tracker(cx)
            .filter(|device| device.events_connected)
        else {
            return Some(
                row.child("To set a group's exposure, connect a tracker and choose it in Setup.")
                    .child(
                        button(
                            "screens-choose-tracker",
                            "Go to Setup",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ScreensEvent::Setup))),
                    ),
            );
        };
        (self.groups.read(cx).views().count() > 1).then(|| {
            let label = crate::views::device_label_in(&device, &self.hub.read(cx).devices);
            row.child(format!(
                "Edit exposure and Check screens are for {label}, the tracker chosen in Setup."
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
            (1, 0, "1 tracker"),
            (1, 1, "1 tracker, with its own exposure"),
            (12, 0, "12 trackers"),
            (12, 1, "12 trackers, 1 with its own exposure"),
            (12, 2, "12 trackers, 2 with their own exposure"),
        ] {
            assert_eq!(count_label(trackers, own), label);
        }
    }
}
