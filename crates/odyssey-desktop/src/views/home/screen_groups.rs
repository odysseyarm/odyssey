use futures::StreamExt as _;
use gpui::component::input::InputState;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Div, Entity, ParentElement as _, Render, Styled as _, Subscription,
    Task, Window, div, px,
};
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_server_interface::{
    ExposureMode, MarkerPower, ScreenGroup, ScreenGroupsReply, TrackingExposurePreset,
};
use tokio::sync::mpsc;

use crate::components::sensor_settings::{exposure_rows, group_preset};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::{self, Palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::workspace::Workspace;

pub(super) struct ScreenGroups {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    tracker: Option<[u8; 6]>,
    stream: Option<Task<()>>,
    reply: Option<ScreenGroupsReply>,
    stream_error: bool,
    action_error: Option<String>,
    pending: bool,
    edit: Option<MarkerPower>,
    /// A save was tried with a bad value, so the fields show what to fix.
    save_tried: bool,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl ScreenGroups {
    pub(super) fn new(
        hub: Entity<Hub>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = [
            cx.observe(&hub, |this, _, cx| this.sync(cx)),
            cx.observe(&workspace, |this, _, cx| this.sync(cx)),
        ];
        let mut this = Self {
            hub,
            workspace,
            tracker: None,
            stream: None,
            reply: None,
            stream_error: false,
            action_error: None,
            pending: false,
            edit: None,
            save_tried: false,
            exposure: cx.new(|cx| InputState::new(window, cx)),
            gain: cx.new(|cx| InputState::new(window, cx)),
            _subscriptions: subscriptions,
        };
        this.sync(cx);
        this
    }

    fn target(&self, cx: &Context<Self>) -> Option<([u8; 6], DeviceClient)> {
        let hub = self.hub.read(cx);
        let uuid = self.workspace.read(cx).selected_device?;
        let device = hub
            .devices
            .iter()
            .find(|device| device.uuid == uuid && device.events_connected)?;
        Some((uuid, hub.client.as_ref()?.device(device.clone())))
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        let target = self.target(cx);
        let uuid = target.as_ref().map(|(uuid, _)| *uuid);
        if uuid == self.tracker {
            return;
        }
        self.tracker = uuid;
        self.stream = None;
        self.reply = None;
        self.stream_error = false;
        self.action_error = None;
        self.pending = false;
        self.edit = None;
        cx.notify();
        let Some((_, client)) = target else {
            return;
        };
        let (send, mut receive) = mpsc::channel(1);
        let worker = runtime::spawn(async move {
            let Ok(mut updates) = client.subscribe_screen_groups().await else {
                return;
            };
            while let Some(Ok(reply)) = updates.next().await {
                if send.send(reply).await.is_err() {
                    return;
                }
            }
        });
        self.stream = Some(cx.spawn(async move |this, cx| {
            let _abort = AbortOnDrop(worker);
            while let Some(reply) = receive.recv().await {
                if this
                    .update(cx, |this, cx| {
                        this.reply = Some(reply);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.reply = None;
                this.stream_error = true;
                cx.notify();
            });
        }));
    }

    fn set_mode(&mut self, mode: ExposureMode, cx: &mut Context<Self>) {
        let Some((uuid, device)) = self.target(cx) else {
            return;
        };
        if self.pending {
            return;
        }
        self.pending = true;
        self.action_error = None;
        cx.notify();
        let done = runtime::spawn(async move { device.set_exposure_mode(mode).await });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if this.tracker != Some(uuid) {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => this.action_error = Some(error.to_string()),
                    Err(_) => {
                        this.action_error =
                            Some("Odyssey couldn't change the exposure mode. Try again.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn activate(
        &mut self,
        power: MarkerPower,
        preset: Option<TrackingExposurePreset>,
        cx: &mut Context<Self>,
    ) {
        let Some((uuid, device)) = self.target(cx) else {
            return;
        };
        if self.pending {
            return;
        }
        self.pending = true;
        self.action_error = None;
        cx.notify();
        let done = runtime::spawn(async move { device.activate_screen_group(power, preset).await });
        cx.spawn(async move |this, cx| {
            let result = done.await;
            let _ = this.update(cx, |this, cx| {
                if this.tracker != Some(uuid) {
                    return;
                }
                this.pending = false;
                match result {
                    Ok(Ok(())) => this.edit = None,
                    Ok(Err(error)) => this.action_error = Some(error.to_string()),
                    Err(_) => {
                        this.action_error =
                            Some("Odyssey couldn't finish switching groups. Try again.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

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
        self.exposure.update(cx, |input, cx| {
            input.set_value(exposure.to_string(), window, cx);
        });
        self.gain.update(cx, |input, cx| {
            input.set_value(gain.to_string(), window, cx);
        });
        self.action_error = None;
        cx.notify();
    }

    fn save_exposure(&mut self, power: MarkerPower, cx: &mut Context<Self>) {
        let (exposure, gain) = (
            self.exposure.read(cx).value().to_string(),
            self.gain.read(cx).value().to_string(),
        );
        if let Ok(preset) = group_preset(&exposure, &gain) {
            self.activate(power, Some(preset), cx);
        } else {
            self.save_tried = true;
            cx.notify();
        }
    }

    fn screen_name(&self, id: u32, cx: &Context<Self>) -> String {
        let Ok(id) = u8::try_from(id) else {
            return format!("Screen {id}");
        };
        self.workspace
            .read(cx)
            .calibrations
            .iter()
            .find_map(|(monitor, &screen_id)| {
                (screen_id == id)
                    .then_some(monitor.name.as_deref())
                    .flatten()
            })
            .map_or_else(
                || screen_label(id),
                |name| format!("{name} · {}", screen_label(id)),
            )
    }

    fn group(
        &self,
        group: &ScreenGroup,
        reply: &ScreenGroupsReply,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let power = group.power();
        let active = reply.active_power == Some(group.power);
        let released = active && reply.exposure_mode != ExposureMode::Group as i32;
        let fixed = active && group.preset.is_some() && !released;
        let editing = self.edit == Some(power);
        let (name, wiring) = match power {
            MarkerPower::Low => ("Low power", "Two wires"),
            MarkerPower::High => ("High power", "Third wire connected"),
        };
        let status = if released {
            "In use · own exposure"
        } else if active {
            "In use"
        } else {
            "Not in use"
        };
        let mut card =
            div()
                .flex()
                .flex_col()
                .gap_3()
                .border_1()
                .border_color(p.line)
                .rounded_md()
                .p_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                        .child(
                            div()
                                .text_sm()
                                .text_color(if active { p.success } else { p.fg_muted })
                                .child(status),
                        ),
                )
                .child(div().text_sm().text_color(p.fg_muted).child(
                    group.preset.as_ref().map_or_else(
                        || wiring.to_owned(),
                        |preset| {
                            format!(
                                "{wiring} · {} µs · Gain {}",
                                preset.exposure_us, preset.gain
                            )
                        },
                    ),
                ))
                .children(group.screen_ids.iter().map(|id| {
                    let detected = reply.detected_screens.contains(id);
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_between()
                        .gap_2()
                        .text_sm()
                        .child(self.screen_name(*id, cx))
                        .when(fixed, |row| {
                            row.child(
                                div()
                                    .text_color(if detected { p.success } else { p.fg_muted })
                                    .child(if detected {
                                        "Markers detected"
                                    } else {
                                        "Not checked yet"
                                    }),
                            )
                        })
                }));
        if fixed {
            let all_detected = group
                .screen_ids
                .iter()
                .all(|screen| reply.detected_screens.contains(screen));
            card = card.child(div().text_sm().text_color(p.fg_muted).child(if all_detected {
                "The tracker saw all six markers on every screen. Check again if you change where you play or the room lighting."
            } else {
                "From where you play, aim at the center of each screen. Keep all six markers in view until it says Markers detected. If a screen stays unchecked, check the wiring, keep sunlight away from the markers, or adjust exposure."
            }));
        }
        if !reply.presets_supported {
            return card;
        }
        if editing {
            return card.child(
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
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child("Camera brightness"),
                    )
                    .child(exposure_rows(&self.exposure, &self.gain, self.save_tried, p, cx))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button("screen-group-dimmer", "Dimmer", ButtonKind::Secondary, p).small().disabled(self.pending)
                                .on_click(cx.listener(|this, _, window, cx| this.step_brightness(-1, window, cx))))
                            .child(button("screen-group-brighter", "Brighter", ButtonKind::Secondary, p).small().disabled(self.pending)
                                .on_click(cx.listener(|this, _, window, cx| this.step_brightness(1, window, cx)))),
                    )
                    .child(div().text_sm().text_color(p.fg_muted).child("Every screen in this group shares these values, and the tracker keeps them. Exposure must fit the tracker's frame rate. Saving applies the group, which turns off auto exposure."))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button("screen-group-save", "Save and use", ButtonKind::Primary, p).disabled(self.pending)
                                .on_click(cx.listener(move |this, _, _, cx| this.save_exposure(power, cx))))
                            .child(button("screen-group-cancel", "Cancel", ButtonKind::Ghost, p).disabled(self.pending)
                                .on_click(cx.listener(|this, _, _, cx| { this.edit = None; this.save_tried = false; this.action_error = None; cx.notify(); }))),
                    ),
            );
        }
        let preset = group.preset.clone();
        let action = if !active {
            Some("Use group")
        } else if fixed {
            Some("Check again")
        } else if !released && preset.is_none() {
            Some("Use tracker settings")
        } else {
            None
        };
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(action.map(|action| {
                    button(
                        ("screen-group-use", group.power as usize),
                        action,
                        if fixed {
                            ButtonKind::Secondary
                        } else {
                            ButtonKind::Primary
                        },
                        p,
                    )
                    .small()
                    .disabled(self.pending || self.edit.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| this.activate(power, None, cx)))
                }))
                .child(
                    button(
                        ("screen-group-edit", group.power as usize),
                        "Edit exposure",
                        ButtonKind::Ghost,
                        p,
                    )
                    .small()
                    .disabled(self.pending || self.edit.is_some())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let start = preset.clone().unwrap_or(TrackingExposurePreset {
                            exposure_us: 4000,
                            gain: 4,
                        });
                        this.exposure.update(cx, |input, cx| {
                            input.set_value(start.exposure_us.to_string(), window, cx);
                        });
                        this.gain.update(cx, |input, cx| {
                            input.set_value(start.gain.to_string(), window, cx);
                        });
                        this.edit = Some(power);
                        this.save_tried = false;
                        this.action_error = None;
                        cx.notify();
                    })),
                ),
        )
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Render for ScreenGroups {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let p = &theme::palette(cx);
        let Some(reply) = self.reply.as_ref().filter(|reply| !reply.groups.is_empty()) else {
            if self.stream_error && !self.workspace.read(cx).saved_calibration_ids.is_empty() {
                return ui::card(p)
                    .child(ui::card_title(p, "Screen groups"))
                    .child("Couldn't read the tracker's screen groups.")
                    .child(
                        button(
                            "screen-groups-reload",
                            "Try again",
                            ButtonKind::Secondary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tracker = None;
                            this.sync(cx);
                        })),
                    );
            }
            return div();
        };
        ui::card(p).gap_3()
            .child(ui::card_title(p, "Screen groups"))
            .child(div().text_sm().text_color(p.fg_muted).child("Screens with the same marker power can share one exposure and gain. The tracker follows screens in the active group only. To play on screens with different marker power, switch groups here first."))
            .when(reply.presets_supported, |card| {
                let mode = ExposureMode::try_from(reply.exposure_mode).unwrap_or(ExposureMode::Group);
                let choice = |id: &'static str, label: &'static str, value: ExposureMode, cx: &mut Context<Self>| {
                    button(id, label, if mode == value { ButtonKind::Selected } else { ButtonKind::Secondary }, p)
                        .small()
                        .disabled(self.pending || self.edit.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| this.set_mode(value, cx)))
                };
                card.child(div().flex().flex_col().gap_2()
                    .child(div().flex().flex_wrap().items_center().gap_2()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Exposure"))
                        .child(ui::experimental(p, "Auto exposure can make tracking stutter."))
                        .child(choice("exposure-mode-group", "From group", ExposureMode::Group, cx))
                        .child(choice("exposure-mode-auto", "Auto", ExposureMode::Auto, cx))
                        .child(choice("exposure-mode-fixed", "Tracker settings", ExposureMode::Fixed, cx)))
                    .child(div().text_sm().text_color(p.fg_muted).child("Use group on a card picks which screens the tracker follows. This chooses where exposure and gain come from: the group in use, the firmware's auto exposure, or the values in Tracker settings. Each choice is saved for this tracker.")))
            })
            .when(!reply.presets_supported && reply.groups.len() > 1, |card| {
                card.child(ui::alert(
                    AlertKind::Warning, p,
                    "This tracker can't switch screen groups. Check Devices for a firmware update. Until then, use the same marker wiring on every screen you want to track.",
                ))
            })
            .when_some(self.action_error.as_ref().or(reply.apply_error.as_ref()).cloned(), |card, message| card.child(ui::alert(AlertKind::Danger, p, message)))
            .when(self.pending, |card| card.child(div().text_sm().child("Applying screen group…")))
            .child(div().flex().flex_wrap().gap_3().children(reply.groups.iter().map(|group| {
                let basis = if self.edit == Some(group.power()) { 560. } else { 340. };
                self.group(group, reply, p, cx).flex_basis(px(basis)).flex_grow(1.).min_w_0()
            })))
    }
}
