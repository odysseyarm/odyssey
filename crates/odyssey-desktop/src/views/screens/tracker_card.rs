//! The selected tracker: the group it follows, and where its exposure comes from.

use gpui::prelude::FluentBuilder as _;
use gpui::{Context, Div, FontWeight, ParentElement as _, Styled as _, div};
use odyssey_hub_server_interface::{ExposureMode, ScreenGroupsReply};

use super::exposure::{DEFAULT_EXPOSURE, ExposureOf, active_preset, describe, mode_of};
use super::{OpenSetup, ScreensView};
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
                    "Connect and choose a tracker in Setup to pick the group it follows and set the exposure it uses.",
                ))
                .child(
                    div().flex().child(
                        button("screens-choose-tracker", "Go to Setup", ButtonKind::Secondary, p)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenSetup))),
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
        card.child(ui::card_title(p, label))
            .child(div().text_sm().text_color(p.fg_muted).child(follows))
            .when(!reply.presets_supported && reply.groups.len() > 1, |card| {
                card.child(ui::alert(
                    AlertKind::Warning,
                    p,
                    "This tracker can switch groups, but it keeps the same exposure for all of them. Check Devices for a firmware update. Until then, use the same marker wiring on every screen you want to track.",
                ))
            })
            .children(self.exposure_choice(&reply, group.as_deref(), p, cx))
    }

    /// Where the exposure comes from, what it is now, and how to change it. `None` for a tracker
    /// whose exposure isn't set here.
    fn exposure_choice(
        &self,
        reply: &ScreenGroupsReply,
        group: Option<&str>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let auto = self.own.reading.and_then(|reading| reading.auto);
        let mode = if reply.presets_supported {
            mode_of(reply)
        } else if auto == Some(true) {
            ExposureMode::Auto
        } else {
            // Without group exposures, the tracker only has its own.
            self.own.reading?;
            ExposureMode::Fixed
        };
        let busy = self.groups.read(cx).pending() || self.own.busy || self.form_open();
        let choice = |id: &'static str, label: &'static str, value: ExposureMode| {
            button(
                id,
                label,
                if mode == value {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                p,
            )
            .small()
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.groups
                    .update(cx, |groups, cx| groups.set_mode(value, cx));
            }))
        };
        let editing = self.editing_exposure == Some(ExposureOf::Tracker);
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
            (ExposureMode::Fixed, _) => {
                "The tracker keeps this exposure and gain, whichever group it follows.".to_owned()
            }
        };
        let set = self
            .own
            .reading
            .map_or(DEFAULT_EXPOSURE, |reading| reading.set);
        let shows_own = mode != ExposureMode::Group || active_preset(reply).is_none();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("Exposure"))
                        .when(reply.presets_supported, |row| {
                            row.child(choice(
                                "exposure-mode-group",
                                "From group",
                                ExposureMode::Group,
                            ))
                        })
                        .when(reply.presets_supported || auto.is_some(), |row| {
                            row.child(choice("exposure-mode-auto", "Auto", ExposureMode::Auto))
                                .child(choice("exposure-mode-fixed", "Fixed", ExposureMode::Fixed))
                        }),
                )
                .child(div().text_sm().text_color(p.fg_muted).child(about))
                .when(shows_own && !editing, |choices| {
                    choices.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .child(reading.unwrap_or_else(|| {
                                if self.own.failed {
                                    "Couldn't read the exposure and gain."
                                } else {
                                    "Reading the exposure and gain…"
                                }
                                .to_owned()
                            }))
                            .when(mode == ExposureMode::Auto || self.own.failed, |row| {
                                row.child(
                                    button("exposure-read", "Read again", ButtonKind::Ghost, p)
                                        .small()
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.read_own_exposure(cx);
                                        })),
                                )
                            })
                            .when(mode == ExposureMode::Fixed && !self.own.failed, |row| {
                                row.child(
                                    button(
                                        "exposure-edit",
                                        "Edit exposure",
                                        ButtonKind::Secondary,
                                        p,
                                    )
                                    .small()
                                    .disabled(busy)
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.edit_exposure(
                                                ExposureOf::Tracker,
                                                set.exposure_us.into(),
                                                set.gain.into(),
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            }),
                    )
                })
                .when(editing, |choices| {
                    choices.child(self.exposure_form(ExposureOf::Tracker, p, cx))
                })
                .when(mode == ExposureMode::Auto, |choices| {
                    choices.child(ui::experimental(
                        p,
                        "Auto exposure can make tracking stutter.",
                    ))
                }),
        )
    }
}
