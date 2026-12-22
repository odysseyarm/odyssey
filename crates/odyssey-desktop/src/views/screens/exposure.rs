//! The form that sets an exposure and gain, for a screen group or for the tracker itself, and what
//! the tracker says it uses on its own.

use gpui::{Context, Div, FontWeight, ParentElement as _, Styled as _, Task, Window, div};
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_common::device::Device;
use odyssey_hub_server_interface::{ExposureMode, ScreenGroupsReply, TrackingExposurePreset};

use super::ScreensView;
use crate::components::sensor_settings::{
    ExposureGain, TrackerExposure, exposure_preset, exposure_rows, has_tracker_exposure,
    read_live_exposure, read_tracker_exposure, save_tracker_exposure,
};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;

/// What empty fields start from: the setting a tracker ships with.
pub(super) const DEFAULT_EXPOSURE: ExposureGain = ExposureGain {
    exposure_us: 4000,
    gain: 4,
};

/// Whose exposure the open form sets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExposureOf {
    Group(u32),
    Tracker,
}

/// What decides a tracker's own exposure. It is read again when any of it changes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    tracker: [u8; 6],
    mode: i32,
    group: Option<u32>,
}

/// The exposure of a tracker that doesn't take it from a group.
#[derive(Default)]
pub(super) struct OwnExposure {
    source: Option<Source>,
    pub(super) reading: Option<TrackerExposure>,
    pub(super) failed: bool,
    pub(super) busy: bool,
    error: Option<String>,
    task: Option<Task<()>>,
}

/// The exposure and gain saved for the group in use, when the tracker can apply them.
pub(super) fn active_preset(reply: &ScreenGroupsReply) -> Option<&TrackingExposurePreset> {
    reply
        .groups
        .iter()
        .find(|group| Some(group.id) == reply.active_group)
        .filter(|_| reply.presets_supported)?
        .preset
        .as_ref()
}

pub(super) fn mode_of(reply: &ScreenGroupsReply) -> ExposureMode {
    ExposureMode::try_from(reply.exposure_mode).unwrap_or(ExposureMode::Group)
}

pub(super) fn describe(
    exposure_us: impl std::fmt::Display,
    gain: impl std::fmt::Display,
) -> String {
    format!("{exposure_us} µs · Gain {gain}")
}

impl ScreensView {
    pub(super) fn selected_tracker(&self, cx: &Context<Self>) -> Option<Device> {
        let uuid = self.workspace.read(cx).selected_device?;
        let hub = self.hub.read(cx);
        hub.devices
            .iter()
            .find(|device| device.uuid == uuid)
            .cloned()
    }

    fn tracker_client(&self, cx: &Context<Self>) -> Option<DeviceClient> {
        let device = self
            .selected_tracker(cx)
            .filter(|device| device.events_connected)?;
        Some(self.hub.read(cx).client()?.device(device))
    }

    /// Reads the tracker's own exposure when something other than a group sets it. Reading
    /// pauses the tracker's data for a moment, so it happens once per change.
    pub(super) fn sync_own_exposure(&mut self, cx: &mut Context<Self>) {
        let source = self
            .selected_tracker(cx)
            .filter(|device| device.events_connected && has_tracker_exposure(device.product_id))
            .zip(self.groups.read(cx).tracker())
            .filter(|(_, reply)| {
                mode_of(reply) != ExposureMode::Group || active_preset(reply).is_none()
            })
            .map(|(device, reply)| Source {
                tracker: device.uuid,
                mode: reply.exposure_mode,
                group: reply.active_group,
            });
        if source == self.own.source {
            return;
        }
        self.own = OwnExposure {
            source,
            ..OwnExposure::default()
        };
        if source.is_some() {
            self.read_own_exposure(cx);
        }
    }

    pub(super) fn read_own_exposure(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.tracker_client(cx) else {
            return;
        };
        self.own.busy = true;
        self.own.failed = false;
        cx.notify();
        let read = runtime::spawn(async move { read_tracker_exposure(&client).await });
        self.own.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                this.own.busy = false;
                match result {
                    Ok(Ok(reading)) => this.own.reading = Some(reading),
                    Ok(Err(error)) => {
                        tracing::warn!("Could not read the tracker's exposure: {error:#}");
                        this.own.failed = true;
                    }
                    Err(error) => {
                        tracing::error!("Reading the tracker's exposure failed: {error}");
                        this.own.failed = true;
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn edit_exposure(
        &mut self,
        of: ExposureOf,
        exposure_us: u32,
        gain: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel(cx);
        self.fill_exposure(exposure_us, gain, window, cx);
        self.editing_exposure = Some(of);
    }

    /// Moves the typed exposure and gain `step` rungs along the brightness scale.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        let exposure = self.exposure.read(cx).value().trim().parse::<u16>();
        let gain = self.gain.read(cx).value().trim().parse::<u8>();
        let next = nearest(
            exposure.unwrap_or(DEFAULT_EXPOSURE.exposure_us),
            gain.unwrap_or(DEFAULT_EXPOSURE.gain),
        )
        .saturating_add_signed(step)
        .min(LADDER.len() - 1);
        let (exposure, gain) = LADDER[next];
        self.fill_exposure(exposure.into(), gain.into(), window, cx);
        self.clear_exposure_error(cx);
    }

    fn clear_exposure_error(&mut self, cx: &mut Context<Self>) {
        self.own.error = None;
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

    /// Fills the fields with what the camera uses right now, such as what auto exposure settled on.
    fn use_current_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.tracker_client(cx) else {
            return;
        };
        self.own.busy = true;
        self.clear_exposure_error(cx);
        cx.notify();
        let read = runtime::spawn(async move { read_live_exposure(&client).await });
        self.own.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.own.busy = false;
                if let Ok(Ok(live)) = result {
                    this.fill_exposure(live.exposure_us.into(), live.gain.into(), window, cx);
                } else {
                    tracing::warn!("Could not read the exposure in use");
                    this.own.error =
                        Some("Couldn't read the tracker's exposure. Try again.".into());
                }
                cx.notify();
            });
        }));
    }

    fn save_exposure(&mut self, of: ExposureOf, cx: &mut Context<Self>) {
        let (exposure, gain) = (
            self.exposure.read(cx).value().to_string(),
            self.gain.read(cx).value().to_string(),
        );
        let Ok(preset) = exposure_preset(&exposure, &gain) else {
            self.save_tried = true;
            cx.notify();
            return;
        };
        match of {
            ExposureOf::Group(group) => self
                .groups
                .update(cx, |groups, cx| groups.activate(group, Some(preset), cx)),
            ExposureOf::Tracker => self.save_own_exposure(preset, cx),
        }
    }

    fn save_own_exposure(&mut self, preset: TrackingExposurePreset, cx: &mut Context<Self>) {
        let Some(client) = self.tracker_client(cx) else {
            return;
        };
        self.own.busy = true;
        self.own.error = None;
        cx.notify();
        let save = runtime::spawn(async move { save_tracker_exposure(&client, preset).await });
        self.own.task = Some(cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| {
                this.own.busy = false;
                match result {
                    Ok(Ok(())) => {
                        this.close_forms();
                        this.read_own_exposure(cx);
                    }
                    Ok(Err(error)) => {
                        tracing::warn!("Could not set the tracker's exposure: {error:#}");
                        this.own.error =
                            Some("Couldn't save the exposure and gain. Try again.".into());
                    }
                    Err(error) => {
                        tracing::error!("Setting the tracker's exposure failed: {error}");
                        this.own.error = Some("An unknown error occurred. Try again.".into());
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn exposure_form(&self, of: ExposureOf, p: &Palette, cx: &Context<Self>) -> Div {
        let groups = self.groups.read(cx);
        let busy = groups.pending() || self.own.busy;
        let error = self
            .own
            .error
            .clone()
            .or_else(|| groups.error().map(ToOwned::to_owned));
        let (about, save) = match of {
            ExposureOf::Group(_) => (
                "Every screen in this group shares these values. They are saved for this tracker only. Exposure must fit the tracker's frame rate. Saving switches the tracker to this group and turns off auto exposure.",
                "Save and use",
            ),
            ExposureOf::Tracker => (
                "The tracker uses these values for every group and keeps them after you turn it off. Exposure must fit the tracker's frame rate.",
                "Save",
            ),
        };
        let small = |id: &'static str, label: &'static str, kind: ButtonKind| {
            button(id, label, kind, p).small().disabled(busy)
        };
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
                        small("exposure-dimmer", "Dimmer", ButtonKind::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.step_brightness(-1, window, cx)),
                        ),
                    )
                    .child(
                        small("exposure-brighter", "Brighter", ButtonKind::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.step_brightness(1, window, cx)),
                        ),
                    )
                    .child(
                        small("exposure-current", "Use current values", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.use_current_values(window, cx);
                            })),
                    ),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(about))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        small("exposure-save", save, ButtonKind::Primary).on_click(
                            cx.listener(move |this, _, _, cx| this.save_exposure(of, cx)),
                        ),
                    )
                    .child(
                        small("exposure-cancel", "Cancel", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
    }
}
