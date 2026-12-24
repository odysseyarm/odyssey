//! One line of the page: a screen, or several that are grouped, with how many trackers are on it and
//! its actions.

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
        let here = reply.filter(|reply| reply.active_group == Some(id));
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
        let mut card = ui::card(p)
            .gap_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child(group.name.clone()),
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
        // A screen that has the card to itself is named by its title.
        let titled = given_name(group).is_none() && group.screen_ids.len() == 1;
        for screen in screens_of(group) {
            let status = confirms.then(|| {
                if detected(&u32::from(screen)) {
                    div().text_color(p.success_ink).child("Markers detected")
                } else {
                    div().text_color(p.fg_muted).child("Not checked")
                }
            });
            card = card.child(match self.home_group(screen, cx) {
                Some(home) if home != id => self.listed_elsewhere(screen, home, status, p, cx),
                _ => self
                    .screen_row(screen, titled, status, p, cx)
                    .into_any_element(),
            });
        }
        let all_detected = !group.screen_ids.is_empty() && group.screen_ids.iter().all(detected);
        if confirms && self.checking == Some(id) {
            card = card.child(div().text_sm().text_color(p.fg_muted).child(if all_detected {
                "The tracker saw all six markers on every screen. Check again if you change where you play or the room lighting."
            } else {
                "From where you play, aim at the center of each screen. Keep all six markers in view until it says Markers detected. If a screen stays unchecked, check the wiring, keep sunlight away from the markers, or adjust exposure."
            }));
        }
        if let Some(editor) = self
            .editor
            .as_ref()
            .filter(|editor| editor.group() == Some(id))
        {
            return card.child(self.group_form(editor, p, cx));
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
        let take_apart = take_apart(group, groups.groups());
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
        let edited = group.clone();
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
            .child(
                action("screen-group-edit", "Edit", ButtonKind::Ghost).on_click(cx.listener(
                    move |this, _, window, cx| this.edit_group(Some(&edited), window, cx),
                )),
            )
            .when(has_screens, |actions| {
                actions.child(
                    action("screen-group-exposure", "Edit exposure", ButtonKind::Ghost).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.edit_exposure(id, preset, window, cx);
                        }),
                    ),
                )
            })
            .children(take_apart.map(|label| {
                action("screen-group-remove", label, ButtonKind::Ghost).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.groups.update(cx, |groups, cx| groups.remove(id, cx));
                    },
                ))
            }))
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

/// What the button that takes `group` apart is called. A screen on its own has none, because it
/// always has a place. An earlier version could make groups without a screen, or several with the
/// same one, and those can go.
fn take_apart(group: &ScreenGroup, groups: &[ScreenGroup]) -> Option<&'static str> {
    let elsewhere = |screen: &u32| {
        groups
            .iter()
            .any(|other| other.id != group.id && other.screen_ids.contains(screen))
    };
    if group.screen_ids.iter().all(elsewhere) {
        Some("Remove")
    } else {
        (group.screen_ids.len() > 1).then_some("Separate")
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_server_interface::ScreenGroup;

    use super::take_apart;

    #[test]
    fn only_a_group_that_leaves_every_screen_a_place_can_go() {
        let group = |id, screen_ids: &[u32]| ScreenGroup {
            id,
            screen_ids: screen_ids.to_vec(),
            ..ScreenGroup::default()
        };
        let groups = [
            group(1, &[0]),
            group(2, &[1, 2]),
            group(3, &[]),
            group(4, &[2]),
        ];
        let labels: Vec<_> = groups
            .iter()
            .map(|group| take_apart(group, &groups))
            .collect();
        assert_eq!(
            labels,
            [None, Some("Separate"), Some("Remove"), Some("Remove")]
        );
    }
}
