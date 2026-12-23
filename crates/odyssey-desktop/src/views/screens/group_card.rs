//! One screen group: its screens, whether the tracker uses it, and its actions.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement as _, ParentElement as _, Styled as _, div,
};
use odyssey_common::MarkerPower;
use odyssey_hub_server_interface::{
    ExposureMode, ScreenGroup, ScreenGroupsReply, TrackingExposurePreset,
};

use super::ScreensView;
use super::exposure::{DEFAULT_EXPOSURE, describe};
use crate::components::marker_power;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::{ScreenGroups, power_of};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

impl ScreensView {
    /// `group` comes from the hub's list. `reply` adds what the selected tracker knows about it.
    pub(super) fn group_card(
        &self,
        group: &ScreenGroup,
        reply: Option<&ScreenGroupsReply>,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = group.id;
        let active = reply.is_some_and(|reply| reply.active_group == Some(id));
        let preset = reply
            .and_then(|reply| reply.groups.iter().find(|group| group.id == id))
            .and_then(|group| group.preset.as_ref())
            .map(|preset| (preset.exposure_us, preset.gain));
        let released =
            active && reply.is_some_and(|reply| reply.exposure_mode != ExposureMode::Group as i32);
        let supported = reply.is_some_and(|reply| reply.presets_supported);
        // The camera only confirms screens while the group's exposure is applied.
        let confirms = active && supported && preset.is_some() && !released;
        let detected =
            |screen: &u32| reply.is_some_and(|reply| reply.detected_screens.contains(screen));
        let power = marker_power::name(power_of(group));
        let summary = match preset {
            _ if !supported || group.screen_ids.is_empty() => power.to_owned(),
            Some((exposure_us, gain)) => format!("{power} · {}", describe(exposure_us, gain)),
            None => format!("{power} · No exposure saved yet"),
        };
        let mut card = ui::card(p)
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child(group.name.clone()),
                    )
                    .children(reply.map(|_| {
                        div()
                            .text_sm()
                            .text_color(if active { p.success_ink } else { p.fg_muted })
                            .child(if active { "In use" } else { "Not in use" })
                    })),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(summary))
            .child(self.follower_count(id, p, cx));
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
        if self.confirming_remove == Some(id) {
            return card.child(self.remove_question(group, p, cx));
        }
        let busy = self.groups.read(cx).pending() || self.form_open();
        let action = if group.screen_ids.is_empty() || reply.is_none() {
            None
        } else if !active {
            Some("Use group")
        } else if confirms {
            Some(
                if group.screen_ids.iter().any(detected) || self.checking == Some(id) {
                    "Check again"
                } else {
                    "Check screens"
                },
            )
        } else if supported && !released {
            Some("Save current exposure")
        } else {
            None
        };
        let edited = group.clone();
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(action.map(|action| {
                    button(
                        ("screen-group-use", id as usize),
                        action,
                        if active {
                            ButtonKind::Secondary
                        } else {
                            ButtonKind::Primary
                        },
                        p,
                    )
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.checking = Some(id);
                        this.groups
                            .update(cx, |groups, cx| groups.activate(id, None, cx));
                    }))
                }))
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
                .when(supported && !group.screen_ids.is_empty(), |actions| {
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
                                let (exposure_us, gain) = preset.unwrap_or((
                                    DEFAULT_EXPOSURE.exposure_us.into(),
                                    DEFAULT_EXPOSURE.gain.into(),
                                ));
                                this.edit_exposure(id, exposure_us, gain, window, cx);
                            },
                        )),
                    )
                })
                .children(preset.filter(|_| supported).map(|(exposure_us, gain)| {
                    let preset = TrackingExposurePreset { exposure_us, gain };
                    button(
                        ("screen-group-share", id as usize),
                        "Apply to all trackers",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.groups.update(cx, |groups, cx| {
                            groups.share_exposure(id, preset.clone(), cx);
                        });
                    }))
                })),
        )
        .children(self.share_notice(id, p, cx))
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
        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .text_sm()
            .child(self.screen_name(screen, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(status)
                    .children(home.map(|home| {
                        div()
                            .text_color(p.fg_muted)
                            .child(format!("Also in {}", home.name))
                    }))
                    .children(action),
            )
            .into_any_element()
    }

    /// Says that this group's exposure went to every tracker, and offers to undo it.
    fn share_notice(&self, id: u32, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let groups = self.groups.read(cx);
        let shared = groups.shared().filter(|shared| shared.group == id)?;
        let problem = shared.problem().map(ToOwned::to_owned);
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .border_t_1()
                .border_color(p.line)
                .pt_3()
                .children(problem.map(|problem| ui::alert(AlertKind::Warning, p, problem)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_sm()
                        .child(div().flex_1().min_w_0().child(shared.summary()))
                        .child(
                            button("screen-group-undo-share", "Undo", ButtonKind::Secondary, p)
                                .small()
                                .disabled(groups.pending() || self.form_open())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.groups.update(cx, ScreenGroups::undo_share);
                                })),
                        ),
                ),
        )
    }

    fn remove_question(&self, group: &ScreenGroup, p: &Palette, cx: &Context<Self>) -> Div {
        let groups = self.groups.read(cx);
        let pending = groups.pending();
        let error = groups.error().map(ToOwned::to_owned);
        let id = group.id;
        let left_out: Vec<String> = group
            .screen_ids
            .iter()
            .filter(|screen| {
                !groups
                    .groups()
                    .iter()
                    .any(|other| other.id != id && other.screen_ids.contains(screen))
            })
            .filter_map(|screen| u8::try_from(*screen).ok().map(screen_label))
            .collect();
        let mut body =
            "Screens keep their calibration. A tracker that uses this group switches to another one."
                .to_owned();
        if !left_out.is_empty() {
            body = format!(
                "{body} Trackers stop following {} until you add {} to another group.",
                left_out.join(", "),
                if left_out.len() == 1 { "it" } else { "them" }
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Remove this group?"),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(body))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(
                            "screen-group-confirm-remove",
                            "Remove group",
                            ButtonKind::Danger,
                            p,
                        )
                        .small()
                        .disabled(pending)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.groups.update(cx, |groups, cx| groups.remove(id, cx));
                        })),
                    )
                    .child(
                        button("screen-group-keep", "Cancel", ButtonKind::Secondary, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
    }
}
