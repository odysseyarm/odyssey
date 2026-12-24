//! One screen group: its screens, how many trackers follow it, and its actions.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div,
};
use odyssey_common::MarkerPower;
use odyssey_hub_server_interface::{ExposureMode, ScreenGroup, ScreenGroupsReply};

use super::ScreensView;
use super::exposure::describe;
use crate::components::marker_power;
use crate::components::ui::{self, ButtonKind, button};
use crate::screen_groups::{ScreenGroups, power_of};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

impl ScreensView {
    /// `reply` adds what the selected tracker has seen of the group.
    pub(super) fn group_card(
        &self,
        group: &ScreenGroup,
        reply: Option<&ScreenGroupsReply>,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = group.id;
        let in_use = self.groups.read(cx).active() == Some(id);
        let trackers = self.groups.read(cx).followers(id).count();
        let followed = reply.filter(|reply| reply.active_group == Some(id));
        let preset = group
            .preset
            .as_ref()
            .map(|preset| (preset.exposure_us, preset.gain));
        // The camera only confirms screens while the group's exposure is applied.
        let confirms = preset.is_some()
            && followed.is_some_and(|reply| {
                reply.presets_supported && reply.exposure_mode == ExposureMode::Group as i32
            });
        let detected =
            |screen: &u32| reply.is_some_and(|reply| reply.detected_screens.contains(screen));
        let power = marker_power::name(power_of(group));
        let summary = match preset {
            Some((exposure_us, gain)) => format!("{power} · {}", describe(exposure_us, gain)),
            None => format!("{power} · No exposure saved yet"),
        };
        let mut card = ui::card(p)
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child(group.name.clone()),
                    )
                    .children(usage(in_use, trackers).map(|usage| ui::badge(p, usage))),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(summary))
            .child(self.followers(id, p, cx))
            .children(self.own_followers(id, p, cx));
        if group.screen_ids.is_empty() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("No screens yet. To use this group, select Edit group and add one."),
            );
        }
        for screen in &group.screen_ids {
            let Ok(screen_id) = u8::try_from(*screen) else {
                continue;
            };
            let status = confirms.then(|| {
                if detected(screen) {
                    div().text_color(p.success_ink).child("Markers detected")
                } else {
                    div().text_color(p.fg_muted).child("Not checked")
                }
            });
            let move_to = self.place_menu(screen_id, power_of(group), Some(id), p, cx);
            card = card.child(match self.home_group(screen_id, cx) {
                Some(home) if home != id => {
                    self.listed_elsewhere(screen_id, home, status, move_to, p, cx)
                }
                _ => self
                    .screen_row(screen_id, status, move_to, p, cx)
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
            return card.child(self.group_form(editor, screens, p, cx));
        }
        if self.editing_exposure == Some(id) {
            return card.child(self.exposure_form(id, p, cx));
        }
        let busy = self.groups.read(cx).pending() || self.form_open();
        let check = if group.screen_ids.iter().any(detected) || self.checking == Some(id) {
            "Check again"
        } else {
            "Check screens"
        };
        let edited = group.clone();
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .when(!in_use && !group.screen_ids.is_empty(), |actions| {
                    actions.child(
                        button(
                            ("screen-group-use", id as usize),
                            "Use group",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.groups
                                .update(cx, |groups, cx| groups.use_group(id, cx));
                        })),
                    )
                })
                .when(confirms, |actions| {
                    actions.child(
                        button(
                            ("screen-group-check", id as usize),
                            check,
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.checking = Some(id);
                            this.groups.update(cx, ScreenGroups::check_screens);
                        })),
                    )
                })
                .child(
                    button(
                        ("screen-group-edit", id as usize),
                        "Edit group",
                        ButtonKind::Ghost,
                        p,
                    )
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_group(Some(&edited), window, cx);
                    })),
                )
                .when(!group.screen_ids.is_empty(), |actions| {
                    actions.child(
                        button(
                            ("screen-group-exposure", id as usize),
                            "Edit exposure",
                            ButtonKind::Ghost,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.edit_exposure(id, preset, window, cx);
                            },
                        )),
                    )
                }),
        )
        .children(self.placed_notice(Some(id), p, cx))
    }

    /// A screen another group already shows in full.
    fn listed_elsewhere(
        &self,
        screen: u8,
        home: u32,
        status: Option<Div>,
        action: Option<AnyElement>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let groups = self.groups.read(cx).groups();
        let home = groups.iter().find(|group| group.id == home);
        let shown_in = home.map(|home| div().child(format!("Also in {}", home.name)));
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .child(self.screen_title(screen, status.into_iter().chain(shown_in), p, cx))
            .children(action)
            .into_any_element()
    }

    /// Stands where a removed group was, and offers to put it back.
    pub(super) fn removed_card(&self, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let groups = self.groups.read(cx);
        let removed = groups.removed()?;
        let left_out: Vec<String> = removed.left_out.iter().copied().map(screen_label).collect();
        Some(
            ui::card(p)
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .text_sm()
                        .child(div().min_w_0().child(format!("Removed {}.", removed.name)))
                        .child(
                            button("screen-group-undo-remove", "Undo", ButtonKind::Secondary, p)
                                .small()
                                .disabled(groups.pending() || self.form_open())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.groups.update(cx, ScreenGroups::undo_remove);
                                })),
                        ),
                )
                .children(
                    removed_effect(removed.followed, &left_out)
                        .map(|effect| div().text_sm().text_color(p.fg_muted).child(effect)),
                ),
        )
    }
}

/// Whether trackers use a group. More than one can be in use at once, because a tracker can always
/// use its own. `shared` is the group of every tracker without one.
fn usage(shared: bool, trackers: usize) -> Option<String> {
    match (shared, trackers) {
        (true, _) => Some("In use".to_owned()),
        (false, 0) => None,
        (false, 1) => Some("In use by 1 tracker".to_owned()),
        (false, _) => Some(format!("In use by {trackers} trackers")),
    }
}

/// What removing a group changed besides the group.
fn removed_effect(followed: bool, left_out: &[String]) -> Option<String> {
    let moved = followed.then(|| "Its trackers switched to another group.".to_owned());
    let left_out = match left_out {
        [] => None,
        [screen] => Some(format!(
            "No tracker follows {screen} until you add it to a group."
        )),
        [screens @ .., last] => Some(format!(
            "No tracker follows {} and {last} until you add them to a group.",
            screens.join(", ")
        )),
    };
    let effects: Vec<String> = moved.into_iter().chain(left_out).collect();
    (!effects.is_empty()).then(|| effects.join(" "))
}

#[cfg(test)]
mod tests {
    use super::{removed_effect, usage};

    #[test]
    fn a_group_that_only_some_trackers_use_is_in_use_too() {
        assert_eq!(usage(true, 0).as_deref(), Some("In use"));
        assert_eq!(usage(true, 3).as_deref(), Some("In use"));
        assert_eq!(usage(false, 0), None);
        assert_eq!(usage(false, 1).as_deref(), Some("In use by 1 tracker"));
        assert_eq!(usage(false, 2).as_deref(), Some("In use by 2 trackers"));
    }

    #[test]
    fn a_removed_group_says_what_else_changed() {
        assert_eq!(removed_effect(false, &[]), None);
        assert_eq!(
            removed_effect(
                true,
                &["Screen 2".into(), "Screen 3".into(), "Screen 4".into()]
            )
            .as_deref(),
            Some(
                "Its trackers switched to another group. No tracker follows Screen 2, Screen 3 and Screen 4 until you add them to a group."
            )
        );
    }
}
