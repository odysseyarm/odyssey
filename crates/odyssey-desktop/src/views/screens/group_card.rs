//! One screen group: its screens, whether the tracker uses it, and its actions.

use gpui::prelude::FluentBuilder as _;
use gpui::{Context, Div, FontWeight, ParentElement as _, Styled as _, Window, div};
use odyssey_common::MarkerPower;
use odyssey_hub_server_interface::{ExposureMode, ScreenGroup, ScreenGroupsReply};

use super::ScreensView;
use crate::components::marker_power;
use crate::components::sensor_settings::{exposure_rows, group_preset};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::{ScreenGroups, power_of};
use crate::theme::Palette;
use crate::views::calibrate::automatic::screens::screen_label;

/// What a group without its own exposure and gain starts from: the setting a tracker ships with.
const DEFAULT_EXPOSURE_US: u32 = 4000;
const DEFAULT_GAIN: u32 = 4;

impl ScreensView {
    /// Moves the typed exposure and gain `step` rungs along the brightness scale.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        // Empty fields start from the setting a tracker ships with.
        let exposure = self
            .exposure
            .read(cx)
            .value()
            .trim()
            .parse::<u16>()
            .unwrap_or(4000);
        let gain = self.gain.read(cx).value().trim().parse::<u8>().unwrap_or(4);
        let next = nearest(exposure, gain)
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        let (exposure, gain) = LADDER[next];
        self.fill_exposure(exposure.into(), gain.into(), window, cx);
        self.groups.update(cx, ScreenGroups::clear_error);
    }

    fn fill_exposure(
        &self,
        exposure_us: u32,
        gain: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.exposure.update(cx, |input, cx| {
            input.set_value(exposure_us.to_string(), window, cx);
        });
        self.gain.update(cx, |input, cx| {
            input.set_value(gain.to_string(), window, cx);
        });
    }

    fn save_exposure(&mut self, group: u32, cx: &mut Context<Self>) {
        let (exposure, gain) = (
            self.exposure.read(cx).value().to_string(),
            self.gain.read(cx).value().to_string(),
        );
        if let Ok(preset) = group_preset(&exposure, &gain) {
            self.groups
                .update(cx, |groups, cx| groups.activate(group, Some(preset), cx));
        } else {
            self.save_tried = true;
            cx.notify();
        }
    }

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
        let checking = active && supported && preset.is_some() && !released;
        let detected =
            |screen: &u32| reply.is_some_and(|reply| reply.detected_screens.contains(screen));
        let summary = preset.filter(|_| supported).map_or_else(
            || marker_power::name(power_of(group)).to_owned(),
            |(exposure_us, gain)| {
                format!(
                    "{} · {} µs · Gain {}",
                    marker_power::name(power_of(group)),
                    exposure_us,
                    gain
                )
            },
        );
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
            .child(div().text_sm().text_color(p.fg_muted).child(summary));
        if group.screen_ids.is_empty() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("No screens yet. To use this group, select Edit group and add one."),
            );
        }
        card = card.children(group.screen_ids.iter().map(|screen| {
            let name = u8::try_from(*screen).map_or_else(
                |_| format!("Screen {screen}"),
                |id| self.screen_name(id, cx),
            );
            div()
                .flex()
                .flex_wrap()
                .justify_between()
                .gap_2()
                .text_sm()
                .child(name)
                .when(checking, |row| {
                    row.child(if detected(screen) {
                        div().text_color(p.success_ink).child("Markers detected")
                    } else {
                        div().text_color(p.fg_muted).child("Not checked yet")
                    })
                })
        }));
        if checking {
            card = card.child(div().text_sm().text_color(p.fg_muted).child(
                if group.screen_ids.iter().all(detected) {
                    "The tracker saw all six markers on every screen. Check again if you change where you play or the room lighting."
                } else {
                    "From where you play, aim at the center of each screen. Keep all six markers in view until it says Markers detected. If a screen stays unchecked, check the wiring, keep sunlight away from the markers, or adjust exposure."
                },
            ));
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
        } else if checking {
            Some("Check again")
        } else if supported && !released {
            Some("Use tracker's exposure")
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
                                this.cancel(cx);
                                let (exposure_us, gain) =
                                    preset.unwrap_or((DEFAULT_EXPOSURE_US, DEFAULT_GAIN));
                                this.fill_exposure(exposure_us, gain, window, cx);
                                this.editing_exposure = Some(id);
                            },
                        )),
                    )
                }),
        )
    }

    fn exposure_form(&self, group: u32, p: &Palette, cx: &Context<Self>) -> Div {
        let pending = self.groups.read(cx).pending();
        let error = self.groups.read(cx).error().map(ToOwned::to_owned);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child("Camera brightness"),
            )
            .child(exposure_rows(
                &self.exposure,
                &self.gain,
                self.save_tried,
                p,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("screen-group-dimmer", "Dimmer", ButtonKind::Secondary, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.step_brightness(-1, window, cx);
                            })),
                    )
                    .child(
                        button("screen-group-brighter", "Brighter", ButtonKind::Secondary, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.step_brightness(1, window, cx);
                            })),
                    ),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Every screen in this group shares these values. They are saved for this tracker only. Exposure must fit the tracker's frame rate. Saving switches the tracker to this group and turns off auto exposure.",
            ))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button("screen-group-save", "Save and use", ButtonKind::Primary, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_exposure(group, cx);
                            })),
                    )
                    .child(
                        button("screen-group-cancel", "Cancel", ButtonKind::Ghost, p)
                            .small()
                            .disabled(pending)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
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
