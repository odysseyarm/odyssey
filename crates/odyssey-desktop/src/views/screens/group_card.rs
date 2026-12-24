//! One card of the page: the screens that a tracker can use at once, with how many trackers are on
//! them and what you can change.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div,
};
use odyssey_hub_server_interface::{ExposureMode, ScreenGroup, ScreenGroupsReply};

use super::ScreensView;
use super::exposure::describe;
use crate::components::marker_power;
use crate::components::ui::{self, ButtonKind, button};
use crate::screen_groups::{ScreenGroups, given_name, power_of, screens_of};
use crate::theme::Palette;
use crate::views::moves::done_notice;

impl ScreensView {
    /// `reply` adds what the selected tracker has seen of the group.
    pub(super) fn group_card(
        &self,
        group: &ScreenGroup,
        reply: Option<&ScreenGroupsReply>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = group.id;
        // The screens that the selected tracker uses here. Someone can have chosen only some.
        let used: Vec<u32> = {
            let groups = self.groups.read(cx);
            let place = groups.selected().and_then(|uuid| groups.place(uuid));
            let mut used = place.map_or_else(Vec::new, |place| place.screen_ids.clone());
            used.retain(|screen| group.screen_ids.contains(screen));
            used
        };
        let here = reply.filter(|_| !used.is_empty());
        let preset = group
            .preset
            .as_ref()
            .map(|preset| (preset.exposure_us, preset.gain));
        // The camera only confirms screens while the group's exposure is applied.
        let confirms = preset.is_some()
            && here.is_some_and(|reply| {
                reply.presets_supported && reply.exposure_mode == ExposureMode::Group as i32
            });
        let detected =
            |screen: &u32| reply.is_some_and(|reply| reply.detected_screens.contains(screen));
        let power = marker_power::name(power_of(group));
        let summary = match preset {
            Some((exposure_us, gain)) => format!("{power} · {}", describe(exposure_us, gain)),
            None => format!("{power} · No shared exposure yet"),
        };
        // A screen that has the card to itself is named by its title.
        let titled = match screens_of(group)[..] {
            [screen] if given_name(group).is_none() => Some(screen),
            _ => None,
        };
        let mark = titled.and_then(|screen| self.look_alike_mark(screen, p, cx));
        let mut card = ui::card(p)
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child(group.name.clone())
                    .children(mark),
            )
            .child(self.tracker_count(id, p, cx))
            .child(div().text_sm().text_color(p.fg_muted).child(summary));
        if group.screen_ids.is_empty() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("No screens. Trackers can't aim here."),
            );
        }
        for screen in screens_of(group) {
            let status = (confirms && used.contains(&u32::from(screen))).then(|| {
                if detected(&u32::from(screen)) {
                    div().text_color(p.success_ink).child("Markers detected")
                } else {
                    div().text_color(p.fg_muted).child("Not checked")
                }
            });
            card = card.child(match self.home_group(screen, cx) {
                Some(home) if home != id => self.listed_elsewhere(screen, home, status, p, cx),
                _ => self
                    .screen_row(screen, titled.is_some(), status, p, cx)
                    .into_any_element(),
            });
        }
        card = card.children(self.apart_from(group, p, cx));
        let all_detected = !used.is_empty() && used.iter().all(detected);
        if confirms && self.checking == Some(id) {
            card = card.child(div().text_sm().text_color(p.fg_muted).child(if all_detected {
                "The tracker saw all six markers on every screen. Check again if you change where you play or the room lighting."
            } else {
                "From where you play, aim at the center of each screen. Keep all six markers in view until it says Markers detected. If a screen stays unchecked, check the wiring, keep sunlight away from the markers, or adjust exposure."
            }));
        }
        if self.editing_exposure == Some(id) {
            return card.child(self.exposure_form(id, p, cx));
        }
        let groups = self.groups.read(cx);
        let done = (groups.done_at() == Some(id))
            .then(|| done_notice(&self.groups, p, cx))
            .flatten()
            .map(|done| div().border_t_1().border_color(p.line).pt_3().child(done));
        card.child(self.actions(group, confirms, preset, p, cx))
            .children(done)
    }

    fn actions(
        &self,
        group: &ScreenGroup,
        confirms: bool,
        preset: Option<(u32, u32)>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = group.id;
        let groups = self.groups.read(cx);
        let busy = groups.pending() || self.form_open();
        let has_screens = !group.screen_ids.is_empty();
        let move_here = has_screens && !groups.everyone_in(id);
        let checked = self.checking == Some(id)
            || groups.tracker().is_some_and(|reply| {
                group
                    .screen_ids
                    .iter()
                    .any(|screen| reply.detected_screens.contains(screen))
            });
        let action = |name: &'static str, label: &'static str, kind: ButtonKind| {
            button((name, id as usize), label, kind, p)
                .small()
                .disabled(busy)
        };
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .when(move_here, |actions| {
                actions.child(
                    action(
                        "screens-move-all",
                        "Move all trackers here",
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.groups.update(cx, |groups, cx| groups.move_all(id, cx));
                    })),
                )
            })
            .when(confirms, |actions| {
                actions.child(
                    action(
                        "screen-group-check",
                        if checked { "Check again" } else { "Check" },
                        ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.checking = Some(id);
                        this.groups.update(cx, ScreenGroups::check_screens);
                    })),
                )
            })
            .when(has_screens, |actions| {
                actions.child(
                    action("screen-group-exposure", "Edit exposure", ButtonKind::Ghost).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.edit_exposure(id, preset, window, cx);
                        }),
                    ),
                )
            })
            .when(!group.automatic, |actions| {
                let label = if has_screens {
                    "Switch to automatic"
                } else {
                    "Remove"
                };
                actions.child(
                    action("screen-group-automatic", label, ButtonKind::Ghost).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.groups
                                .update(cx, |groups, cx| groups.make_automatic(id, cx));
                        }),
                    ),
                )
            })
    }

    /// Why a tracker can't use this card's screens and an earlier card's at once, when only their
    /// exposure or their markers' power keeps them apart.
    fn apart_from(&self, group: &ScreenGroup, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let groups = self.groups.read(cx);
        let (other, reason) = keeps_apart(group, groups.groups())?;
        let preset = other.preset.clone().filter(|_| reason == Apart::Exposure);
        let (id, busy) = (group.id, groups.pending() || self.form_open());
        let text = match reason {
            Apart::Exposure => format!(
                "The exposure differs from {}, so a tracker can't use both at once.",
                other.name
            ),
            Apart::Power => format!(
                "The markers need another exposure than those of {}, so a tracker can't use both at once.",
                other.name
            ),
        };
        let same = preset.map(|preset| {
            button(
                ("same-exposure", id as usize),
                "Use the same exposure",
                ButtonKind::Secondary,
                p,
            )
            .small()
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.groups
                    .update(cx, |groups, cx| groups.set_exposure(id, preset.clone(), cx));
            }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .text_sm()
                .text_color(p.fg_muted)
                .child(text)
                .children(same),
        )
    }

    /// A screen another group already shows in full.
    fn listed_elsewhere(
        &self,
        screen: u8,
        home: u32,
        status: Option<Div>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let home = self.groups.read(cx).group(home);
        let shown_in = home.map(|home| div().child(format!("Also in {}", home.name)));
        div()
            .text_sm()
            .child(self.screen_title(screen, false, status.into_iter().chain(shown_in), p, cx))
            .into_any_element()
    }
}

/// What keeps two cards apart, apart from looking alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Apart {
    Exposure,
    Power,
}

/// The first earlier group that `group` would be together with, if that were the same for both.
fn keeps_apart<'a>(
    group: &ScreenGroup,
    groups: &'a [ScreenGroup],
) -> Option<(&'a ScreenGroup, Apart)> {
    let mut earlier = groups
        .iter()
        .take_while(|other| other.id != group.id)
        .filter(|other| other.automatic && group.automatic && !other.screen_ids.is_empty());
    let exposure = |other: &&ScreenGroup| {
        other.power == group.power
            && other
                .preset
                .as_ref()
                .zip(group.preset.as_ref())
                .is_some_and(|(theirs, ours)| theirs != ours)
    };
    if let Some(other) = earlier.clone().find(exposure) {
        return Some((other, Apart::Exposure));
    }
    let other = earlier.find(|other| other.power != group.power)?;
    Some((other, Apart::Power))
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::{MarkerPower, ScreenGroup, TrackingExposurePreset};

    use super::{Apart, keeps_apart};

    #[test]
    fn a_card_says_what_keeps_its_screens_from_joining_others() {
        let group = |id, power: MarkerPower, exposure_us| ScreenGroup {
            id,
            power: power.into(),
            screen_ids: vec![id],
            automatic: true,
            preset: Some(TrackingExposurePreset {
                exposure_us,
                gain: 1,
            }),
            ..ScreenGroup::default()
        };
        let groups = [
            group(0, MarkerPower::Low, 200),
            group(1, MarkerPower::High, 100),
            group(2, MarkerPower::Low, 900),
            // Looks like the first. The warning says so.
            group(3, MarkerPower::Low, 200),
            ScreenGroup {
                automatic: false,
                ..group(4, MarkerPower::High, 300)
            },
        ];
        let reasons: Vec<_> = groups
            .iter()
            .map(|group| keeps_apart(group, &groups).map(|(other, reason)| (other.id, reason)))
            .collect();
        assert_eq!(
            reasons,
            [
                None,
                Some((0, Apart::Power)),
                Some((0, Apart::Exposure)),
                Some((2, Apart::Exposure)),
                None
            ]
        );
    }
}
