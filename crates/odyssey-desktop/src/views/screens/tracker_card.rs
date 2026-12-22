//! The selected tracker: the group it follows, and where its exposure comes from.

use gpui::prelude::FluentBuilder as _;
use gpui::{Context, Div, FontWeight, ParentElement as _, SharedString, Styled as _, div};
use odyssey_hub_server_interface::{ExposureMode, ScreenGroupsReply};

use super::exposure::{active_preset, describe};
use super::{ScreensEvent, ScreensView};
use crate::components::sensor_settings::{exposure_mode, mode_name, override_badge};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;

impl ScreensView {
    pub(super) fn tracker_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let card = ui::card(p).gap_3();
        let muted = |text: &'static str| div().text_sm().text_color(p.fg_muted).child(text);
        let groups = self.groups.read(cx);
        let label = self
            .selected_tracker(cx)
            .map(|device| crate::views::device_label_in(&device, &self.hub.read(cx).devices));
        let Some((label, reply)) = label.zip(groups.tracker().cloned()) else {
            let card = card.child(ui::card_title(p, "Tracker"));
            if groups.tracker_failed() {
                return card
                    .child(muted("Couldn't read which group the tracker uses."))
                    .child(
                        div().flex().child(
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
                    );
            }
            return card
                .child(muted(
                    "Connect and choose a tracker in Setup to see the group it follows and the exposure it uses.",
                ))
                .child(
                    div().flex().child(
                        button("screens-choose-tracker", "Go to Setup", ButtonKind::Secondary, p)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ScreensEvent::Setup))),
                    ),
                );
        };
        let group = reply
            .groups
            .iter()
            .find(|group| Some(group.id) == reply.active_group)
            .map(|group| group.name.clone());
        let follows = group.as_ref().map_or_else(
            || "It isn't following a group.".to_owned(),
            |group| format!("It follows the screens in {group}."),
        );
        let badge = self
            .selected_tracker(cx)
            .and_then(|device| self.override_badge(device.uuid, p, cx));
        card.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(ui::card_title(p, label))
                .children(badge),
        )
            .child(div().text_sm().text_color(p.fg_muted).child(follows))
            .when(!reply.presets_supported && reply.groups.len() > 1, |card| {
                card.child(ui::alert(
                    AlertKind::Warning,
                    p,
                    "This tracker can switch groups, but it keeps the same exposure for all of them. Check Devices for a firmware update. Until then, use the same marker power on every screen you want to track.",
                ))
            })
            .children(self.exposure_in_use(&reply, group.as_deref(), p, cx))
    }

    fn override_badge(&self, uuid: [u8; 6], p: &Palette, cx: &Context<Self>) -> Option<Div> {
        override_badge(p, self.groups.read(cx).exposure_override(uuid)?)
    }

    /// The other connected trackers that don't take their exposure from their group.
    pub(super) fn other_trackers(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let selected = self.workspace.read(cx).selected_device;
        let devices = self.hub.read(cx).devices.clone();
        let rows: Vec<Div> = devices
            .iter()
            .filter(|device| Some(device.uuid) != selected)
            .filter_map(|device| {
                let badge = self.override_badge(device.uuid, p, cx)?;
                let uuid = device.uuid;
                Some(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(crate::views::device_label_in(device, &devices))
                        .child(badge)
                        .child(
                            button(
                                SharedString::from(format!("override-{}", hex::encode(uuid))),
                                "Change in tracker settings",
                                ButtonKind::Ghost,
                                p,
                            )
                            .small()
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(ScreensEvent::Tracker(uuid));
                                },
                            )),
                        ),
                )
            })
            .collect();
        (!rows.is_empty()).then(|| {
            ui::card(p)
                .gap_3()
                .child(ui::card_title(p, "Other trackers"))
                .child(
                    div()
                        .text_sm()
                        .text_color(p.fg_muted)
                        .child("These don't take their exposure from their screen group."),
                )
                .children(rows)
        })
    }

    /// Where the exposure comes from and what it is now. The tracker's settings change it. `None`
    /// for a tracker whose exposure isn't known.
    fn exposure_in_use(
        &self,
        reply: &ScreenGroupsReply,
        group: Option<&str>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if !reply.presets_supported {
            self.own.reading?;
        }
        let mode = exposure_mode(reply, self.own.reading.and_then(|reading| reading.auto));
        let reading = self.own.reading.map(|reading| match mode {
            ExposureMode::Auto => describe(reading.live.exposure_us, reading.live.gain),
            _ => describe(reading.set.exposure_us, reading.set.gain),
        });
        let about = match (mode, group) {
            (ExposureMode::Group, Some(group)) if active_preset(reply).is_some() => {
                format!("The tracker uses the exposure and gain saved for {group}.")
            }
            (ExposureMode::Group, Some(group)) => {
                format!("No exposure is saved for {group} yet, so the tracker uses its own.")
            }
            (ExposureMode::Group, None) => {
                "The tracker uses its own exposure and gain until it follows a group.".to_owned()
            }
            (ExposureMode::Auto, _) => "The tracker adjusts its own exposure and gain.".to_owned(),
            (ExposureMode::Fixed, _) if reply.presets_supported => {
                "The tracker uses its own exposure and gain, whichever group it follows.".to_owned()
            }
            (ExposureMode::Fixed, _) => "The tracker uses its own exposure and gain.".to_owned(),
        };
        let values = match (mode, active_preset(reply)) {
            (ExposureMode::Group, Some(preset)) => describe(preset.exposure_us, preset.gain),
            _ => reading.unwrap_or_else(|| {
                if self.own.failed {
                    "Couldn't read the exposure and gain."
                } else {
                    "Reading the exposure and gain…"
                }
                .to_owned()
            }),
        };
        let busy = self.groups.read(cx).pending() || self.own.busy;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("Exposure: {}", mode_name(mode))),
                        )
                        .child(values),
                )
                .child(div().text_sm().text_color(p.fg_muted).child(about))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            button(
                                "exposure-tracker-settings",
                                "Change in tracker settings",
                                ButtonKind::Secondary,
                                p,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(uuid) = this.workspace.read(cx).selected_device {
                                    cx.emit(ScreensEvent::Tracker(uuid));
                                }
                            })),
                        )
                        .when(mode == ExposureMode::Auto || self.own.failed, |row| {
                            row.child(
                                button("exposure-read", "Read again", ButtonKind::Ghost, p)
                                    .small()
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.read_own_exposure(cx);
                                    })),
                            )
                        }),
                ),
        )
    }
}
