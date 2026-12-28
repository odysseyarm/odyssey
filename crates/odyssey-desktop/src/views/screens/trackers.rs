//! The trackers on Screens: each one under the screen it aims at, and which ones need attention.
//! Devices has their settings.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, px,
};
use odyssey_common::ScreenId;
use odyssey_hub_common::config::{ExposureMode, ScreenGroupId};
use odyssey_hub_common::screens::ScreenGroupInfo;

use super::{ScreensEvent, ScreensView};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::ScreenGroups;
use crate::theme::{ART, Palette, RADIUS, RADIUS_SM};
use crate::views::device_label::format_address;
use crate::views::name_some;

/// How many trackers a screen has room for. With more, the last place counts the rest.
const ROOM: usize = 8;
const WIDTH: f32 = 112.0;
/// A tracker with a name of two lines. The room is kept free, so a card stays as high as it is when a
/// tracker turns to another screen.
pub(super) const HEIGHT: f32 = 80.0;

/// A tracker as a card shows it.
#[derive(Clone)]
pub(super) struct Tracker {
    pub(super) uuid: [u8; 6],
    name: String,
    /// The last of the card's screens that it aimed at.
    pub(super) screen: Option<ScreenId>,
    /// Whether it aims at that screen right now.
    pub(super) aiming: bool,
    custom_exposure: bool,
}

/// The trackers there is room for, in their order. The ones that are aiming come before the others,
/// so the one in your hand is always there.
fn shown(aiming: &[bool]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..aiming.len()).collect();
    if aiming.len() > ROOM {
        order.sort_by_key(|index| !aiming[*index]);
        order.truncate(ROOM - 1);
        order.sort_unstable();
    }
    order
}

/// The tracker's body with its lens, which lights up while it aims at a screen.
fn drawing(aiming: bool, p: &Palette) -> Div {
    let lens = div()
        .size(px(18.))
        .rounded_full()
        .bg(ART.recess)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(11.))
                .rounded_full()
                .bg(if aiming { p.accent } else { ART.glass }),
        );
    let body = div()
        .w(px(40.))
        .h(px(24.))
        .rounded(px(RADIUS_SM))
        .bg(ART.tracker)
        .flex()
        .items_center()
        .justify_center()
        .child(lens);
    div()
        .flex()
        .flex_col()
        .items_center()
        .child(body)
        .child(div().w(px(20.)).h(px(6.)).rounded_b(px(3.)).bg(ART.screw))
}

/// These trackers side by side. Selecting one opens its settings on Devices.
pub(super) fn tracker_row(
    group: ScreenGroupId,
    trackers: &[Tracker],
    p: &Palette,
    cx: &Context<ScreensView>,
) -> Div {
    let aiming: Vec<bool> = trackers.iter().map(|tracker| tracker.aiming).collect();
    let shown = shown(&aiming);
    let hidden = trackers.len() - shown.len();
    let place = |id: ElementId, label: String| {
        let hover = p.surface_hover;
        div()
            .id(id)
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(label)
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .rounded(px(RADIUS))
            .p_1()
            .text_xs()
            .text_center()
            .cursor_pointer()
            .tab_index(0)
            .hover(move |style| style.bg(hover))
            .focus_visible(move |style| style.bg(hover))
    };
    let trackers = shown.into_iter().map(|index| {
        let tracker = &trackers[index];
        let (uuid, name) = (tracker.uuid, tracker.name.clone());
        let label = if tracker.aiming {
            format!("{name}, aiming here")
        } else {
            name.clone()
        };
        let id = format!("screen-tracker-{}-{}", group.get(), format_address(uuid));
        place(ElementId::Name(id.into()), label)
            .child(drawing(tracker.aiming, p))
            .child(
                div()
                    .w_full()
                    .line_clamp(2)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.fg)
                    .child(name),
            )
            .children(
                tracker
                    .custom_exposure
                    .then(|| div().text_color(p.info_ink).child("Custom exposure")),
            )
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ScreensEvent::Tracker(uuid))))
    });
    let more = (hidden > 0).then(|| {
        place(
            ElementId::from(("screen-more-trackers", group.get() as usize)),
            format!("{hidden} more trackers on Devices"),
        )
        .h(px(HEIGHT))
        .justify_center()
        .border_1()
        .border_color(p.line_strong)
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .child(format!("+{hidden}"))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.emit(ScreensEvent::Devices(Some(group)));
        }))
    });
    div()
        .flex()
        .flex_wrap()
        .justify_center()
        .children(trackers)
        .children(more)
}

impl ScreensView {
    /// The connected trackers on `group`, in order of name.
    pub(super) fn trackers_on(&self, group: &ScreenGroupInfo, cx: &Context<Self>) -> Vec<Tracker> {
        let groups = self.groups.read(cx);
        let devices = &self.hub.read(cx).devices;
        let mut trackers: Vec<Tracker> = groups
            .trackers_in(group.id)
            .filter_map(|uuid| {
                let device = devices.iter().find(|device| device.uuid == uuid)?;
                let sight = self.sights.get(&uuid);
                let sight = sight.filter(|sight| group.screens.contains(&sight.screen));
                Some(Tracker {
                    uuid,
                    name: crate::views::device_label_in(device, devices),
                    // With one screen there is no other place to be.
                    screen: match group.screens[..] {
                        [only] => Some(only),
                        _ => sight.map(|sight| sight.screen),
                    },
                    aiming: sight.is_some_and(|sight| sight.now),
                    custom_exposure: groups.exposure_override(uuid) == Some(ExposureMode::Fixed),
                })
            })
            .collect();
        trackers.sort_by_cached_key(|tracker| (tracker.name.to_lowercase(), tracker.uuid));
        trackers
    }

    /// Trackers that aim at no screen, whose screen couldn't be read, or that keep one exposure.
    pub(super) fn tracker_warnings(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let groups = self.groups.read(cx);
        // Without a screen there is nothing to aim at.
        if groups.groups().iter().all(|group| group.screens.is_empty()) {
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
            if reply.uses.is_none() {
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
    use super::{ROOM, shown};

    #[test]
    fn a_tracker_that_is_aiming_is_always_shown() {
        let mut aiming = vec![false; ROOM];
        assert_eq!(shown(&aiming), (0..ROOM).collect::<Vec<_>>());

        // The last place counts the ones that are left out.
        aiming.extend([false, true]);
        assert_eq!(shown(&aiming), [0, 1, 2, 3, 4, 5, ROOM + 1]);
    }
}
