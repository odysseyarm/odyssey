//! What Screens says about trackers: how many are on each screen, and which ones need attention.
//! Devices has the trackers themselves.

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Div, IntoElement as _, ParentElement as _, Styled as _, div};
use odyssey_hub_server_interface::ExposureMode;

use super::{ScreensEvent, ScreensView};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;
use crate::views::name_some;

fn count_label(trackers: usize, custom_exposure: usize) -> String {
    let count = match trackers {
        0 => return "No connected trackers".to_owned(),
        1 => "1 tracker".to_owned(),
        _ => format!("{trackers} trackers"),
    };
    match (trackers, custom_exposure) {
        (_, 0) => count,
        (1, _) => format!("{count}, with a custom exposure"),
        _ => format!("{count}, {custom_exposure} with a custom exposure"),
    }
}

impl ScreensView {
    /// How many connected trackers are in `group`, and the way to them on Devices.
    pub(super) fn tracker_count(&self, group: u32, p: &Palette, cx: &mut Context<Self>) -> Div {
        let groups = self.groups.read(cx);
        let here: Vec<[u8; 6]> = groups.trackers_in(group).collect();
        let custom = here
            .iter()
            .filter(|uuid| groups.exposure_override(**uuid) == Some(ExposureMode::Fixed))
            .count();
        // One tracker's settings are the whole answer. More of them need the list.
        let event = match here[..] {
            [] => None,
            [uuid] => Some(ScreensEvent::Tracker(uuid)),
            _ => Some(ScreensEvent::Devices(Some(group))),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_sm()
            .text_color(if here.is_empty() { p.fg_muted } else { p.fg })
            .child(count_label(here.len(), custom))
            .children(event.map(|event| {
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

    /// Trackers that aim at no screen, whose screen couldn't be read, or that keep one exposure.
    pub(super) fn tracker_warnings(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups = self.groups.read(cx);
        // Without a screen there is nothing to aim at.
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
                        .child(format!(
                            "{} {verb} aiming at any screen.",
                            name_some(&names)
                        ))
                        .children(reasons)
                        .child(
                            div().flex().child(
                                button(
                                    "screens-lost-trackers",
                                    "Choose a screen on Devices",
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
            let verb = if unread.len() == 1 { "is" } else { "are" };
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
                            "Couldn't read which screen {} {verb} on.",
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
                    "{} {verb} the same exposure on every screen. Check Devices for a firmware update. Until then, use the same marker power on every screen you want to track.",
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
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child(format!("Check uses {label}, the tracker chosen in Setup."))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::count_label;

    #[test]
    fn a_screen_counts_its_trackers_and_the_ones_with_a_custom_exposure() {
        for (trackers, custom, label) in [
            (0, 0, "No connected trackers"),
            (1, 0, "1 tracker"),
            (1, 1, "1 tracker, with a custom exposure"),
            (12, 0, "12 trackers"),
            (12, 2, "12 trackers, 2 with a custom exposure"),
        ] {
            assert_eq!(count_label(trackers, custom), label);
        }
    }
}
