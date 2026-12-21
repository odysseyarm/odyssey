use std::sync::Arc;

use odyssey_common::MarkerPower;
use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, TrackerScreenGroups, ui_state_async, ui_state_update_async,
};
use odyssey_hub_server_interface::{
    MarkerPower as WirePower, ScreenGroup, ScreenGroupsReply, TrackingExposurePreset,
};
use odyssey_protocol::v1::{Request, Response, TrackingExposure};
use odyssey_usb::device::VmDevice;
use tokio::sync::watch;

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::context::ScreenCalibrationList;
use crate::device_tasks::tracking::{DeviceTracker, ScreenScope};

pub(super) struct ScreenGroups {
    saved: Option<TrackerScreenGroups>,
    applied: Option<(MarkerPower, ScreenExposurePreset)>,
    mode: ExposureMode,
    screens: Arc<ScreenCalibrationList>,
    supported: bool,
    error: Option<String>,
    reply: watch::Sender<ScreenGroupsReply>,
}

impl ScreenGroups {
    pub(super) async fn load(uuid: [u8; 6], screens: Arc<ScreenCalibrationList>) -> Self {
        Self {
            saved: ui_state_async()
                .await
                .into_value()
                .screen_groups
                .into_iter()
                .find(|group| group.uuid == uuid),
            applied: None,
            mode: ExposureMode::Group,
            screens,
            supported: false,
            error: None,
            reply: watch::Sender::new(ScreenGroupsReply::default()),
        }
    }

    pub(super) async fn restore(&mut self, device: Option<&VmDevice>, tracker: &mut DeviceTracker) {
        self.supported = false;
        self.mode = self
            .saved
            .map_or(ExposureMode::Group, |saved| saved.exposure);
        self.applied = None;
        self.error = None;
        if let Some(device) = device.filter(|device| device.control_ready()) {
            match call_with_timeout(
                CALL_TIMEOUT,
                "Reading tracker features",
                device.supported_endpoints(),
            )
            .await
            {
                Ok(keys) => {
                    self.supported = keys.is_some_and(|keys| {
                        keys.contains(
                            &Request::SetTrackingExposure(TrackingExposure {
                                exposure: 1,
                                gain: 1,
                            })
                            .key(),
                        )
                    });
                }
                Err(error) => tracing::warn!(%error, "Could not discover screen group support"),
            }
            if self.mode != ExposureMode::Group {
                let auto = self.mode == ExposureMode::Auto;
                if let Err((_, error)) = send_exposure(device, Request::SetAutoExposure(auto)).await
                {
                    tracing::warn!(%error, "Could not restore the exposure mode");
                }
            } else if let Some(saved) = self.saved {
                let result = match (self.supported, saved.preset(saved.active)) {
                    (true, Some(preset)) => {
                        apply(device, preset).await.map(|()| (saved.active, preset))
                    }
                    (true, None) => Err("Set the exposure for this screen group again.".into()),
                    (false, _) => {
                        Err("Update the tracker's firmware to use saved screen groups.".into())
                    }
                };
                match result {
                    Ok(applied) => self.applied = Some(applied),
                    Err(error) => self.error = Some(error),
                }
            }
        }
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    fn scope(&self) -> ScreenScope {
        if self.mode != ExposureMode::Group {
            return self.saved.map_or(ScreenScope::Automatic, |saved| {
                ScreenScope::Group(saved.active)
            });
        }
        if let Some((power, _)) = self.applied {
            ScreenScope::Group(power)
        } else if self.saved.is_some() || self.error.is_some() {
            ScreenScope::Inactive
        } else {
            ScreenScope::Automatic
        }
    }

    fn publish(&self) {
        let scope = self.scope();
        let groups = [MarkerPower::Low, MarkerPower::High]
            .into_iter()
            .filter_map(|power| {
                let screen_ids: Vec<_> = self
                    .screens
                    .iter()
                    .filter(|(_, screen)| screen.marker_power == power)
                    .map(|(id, _)| u32::from(*id))
                    .collect();
                (!screen_ids.is_empty()).then(|| ScreenGroup {
                    power: wire_power(power).into(),
                    screen_ids,
                    preset: self
                        .saved
                        .and_then(|saved| saved.preset(power))
                        .map(|preset| TrackingExposurePreset {
                            exposure_us: u32::from(preset.exposure_us),
                            gain: u32::from(preset.gain),
                        }),
                })
            })
            .collect();
        self.reply.send_replace(ScreenGroupsReply {
            active_power: scope
                .power(&self.screens)
                .map(|power| i32::from(wire_power(power))),
            exposure_mode: wire_mode(self.mode).into(),
            groups,
            presets_supported: self.supported,
            detected_screens: Vec::new(),
            apply_error: self.error.clone(),
        });
    }

    pub(super) fn refresh(&mut self, screens: Arc<ScreenCalibrationList>) {
        if !Arc::ptr_eq(&self.screens, &screens) {
            self.screens = screens;
            self.publish();
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<ScreenGroupsReply> {
        self.reply.subscribe()
    }

    /// Takes the exposure from somewhere other than the group. The group stays active, so its
    /// screens stay tracked.
    pub(super) fn leave_group_exposure(&mut self, mode: ExposureMode, tracker: &mut DeviceTracker) {
        self.mode = mode;
        self.applied = None;
        self.error = None;
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    pub(super) fn has_fixed_exposure(&self) -> bool {
        self.applied.is_some()
    }

    pub(super) fn verify(&self, tracker: &DeviceTracker) {
        let Some(screen_id) = tracker.checked_screen() else {
            return;
        };
        if self.applied.is_none()
            || self.reply.receiver_count() == 0
            || self
                .reply
                .borrow()
                .detected_screens
                .contains(&u32::from(screen_id))
            || !tracker.confirms_screen(screen_id, &self.screens)
        {
            return;
        }
        self.reply
            .send_modify(|reply| reply.detected_screens.push(u32::from(screen_id)));
    }
}

impl DeviceHandler {
    pub(super) async fn activate_screen_group(
        &mut self,
        power: MarkerPower,
        preset: Option<ScreenExposurePreset>,
    ) -> Result<(), String> {
        self.screen_groups
            .refresh(self.context.screen_calibrations.load_full());
        if !self
            .screen_groups
            .screens
            .iter()
            .any(|(_, screen)| screen.marker_power == power)
        {
            return Err("Calibrate a screen with this marker power first.".into());
        }
        if self.image_session.is_some() || self.image_reboot_required {
            return Err(
                "Close the camera preview and restore tracking before switching screen groups."
                    .into(),
            );
        }
        if !self.screen_groups.supported {
            return Err("Update the tracker's firmware to use screen groups.".into());
        }
        let uuid = self.device.uuid;
        let mut saved = self.screen_groups.saved.unwrap_or(TrackerScreenGroups {
            uuid,
            active: power,
            low: None,
            high: None,
            exposure: ExposureMode::Group,
        });
        // Switching groups while exposure is released moves only the tracked screens. Selecting
        // the active group again applies its exposure.
        if preset.is_none()
            && self.screen_groups.mode != ExposureMode::Group
            && self
                .screen_groups
                .saved
                .is_some_and(|saved| saved.active != power)
        {
            saved.active = power;
            self.screen_groups.saved = Some(saved);
            self.tracker.select_screen_scope(self.screen_groups.scope());
            self.screen_groups.publish();
            #[cfg(feature = "sim")]
            if !crate::sim::persists(uuid) {
                return Ok(());
            }
            ui_state_update_async(move |state| {
                state.screen_groups.retain(|group| group.uuid != uuid);
                state.screen_groups.push(saved);
            })
            .await
            .map_err(|error| {
                tracing::warn!(%error, "Could not save screen group");
                "The group is active, but Odyssey couldn't save it for next time. Select it again to retry.".to_owned()
            })?;
            return Ok(());
        }
        let preset = if let Some(preset) = preset
            .or_else(|| saved.preset(power))
            .or_else(|| self.screen_groups.applied.map(|(_, preset)| preset))
        {
            preset
        } else {
            let links = self.packet_links();
            let link = links
                .first()
                .ok_or("Reconnect the tracker before switching screen groups.")?;
            call_with_timeout(CALL_TIMEOUT, "Reading tracker exposure", async {
                let exposure = link
                    .read_register(odyssey_protocol::Port::Wf, 0xff, 0x67)
                    .await?;
                let gain = link
                    .read_register(odyssey_protocol::Port::Wf, 0xff, 0x68)
                    .await?;
                Ok::<_, odyssey_usb::Error>(ScreenExposurePreset {
                    exposure_us: u16::from(exposure & 0x7f) * 100,
                    gain,
                })
            })
            .await?
        };
        let request = exposure_request(preset)?;
        let exposure_changed = self
            .screen_groups
            .applied
            .is_none_or(|(_, applied)| applied != preset);
        if exposure_changed {
            let links = self.packet_links();
            let link = links
                .first()
                .ok_or("Reconnect the tracker before switching screen groups.")?;
            self.pause_sensor_streams(&links, "screen group change")
                .await;
            let result = send_exposure(link, request).await;
            self.stream_timers.arm_resume();
            if let Err((unchanged, error)) = result {
                if !unchanged {
                    self.screen_groups.applied = None;
                    self.screen_groups.error = Some(error.clone());
                    self.tracker.select_screen_scope(ScreenScope::Inactive);
                    self.screen_groups.publish();
                }
                return Err(error);
            }
        }
        saved.activate(power, preset);
        self.screen_groups.saved = Some(saved);
        self.screen_groups.applied = Some((power, preset));
        self.screen_groups.mode = ExposureMode::Group;
        self.screen_groups.error = None;
        if exposure_changed || self.tracker.screen_scope() != ScreenScope::Group(power) {
            self.tracker.select_screen_scope(ScreenScope::Group(power));
        }
        self.screen_groups.publish();
        #[cfg(feature = "sim")]
        if !crate::sim::persists(uuid) {
            return Ok(());
        }
        ui_state_update_async(move |state| {
            state.screen_groups.retain(|group| group.uuid != uuid);
            state.screen_groups.push(saved);
        }).await.map_err(|error| {
            tracing::warn!(%error, "Could not save screen group");
            "The group is active, but Odyssey couldn't save it for next time. Select it again to retry.".to_owned()
        })?;
        Ok(())
    }

    /// Chooses where the tracker takes its exposure from and saves the choice. A group with no
    /// saved exposure cannot supply it, so `Group` then applies the tracker's current values.
    pub(super) async fn set_exposure_mode(&mut self, mode: ExposureMode) -> Result<(), String> {
        if self.held_exposure.is_some() {
            return Err("A calibration controls this tracker's exposure right now.".into());
        }
        let Some(saved) = self.screen_groups.saved else {
            return match mode {
                ExposureMode::Group => Ok(()),
                _ => {
                    self.set_firmware_auto_exposure(mode == ExposureMode::Auto)
                        .await
                }
            };
        };
        if mode == ExposureMode::Group {
            return self.activate_screen_group(saved.active, None).await;
        }
        self.set_firmware_auto_exposure(mode == ExposureMode::Auto)
            .await?;
        self.screen_groups
            .leave_group_exposure(mode, &mut self.tracker);
        let mut saved = saved;
        saved.exposure = mode;
        self.screen_groups.saved = Some(saved);
        let uuid = self.device.uuid;
        #[cfg(feature = "sim")]
        if !crate::sim::persists(uuid) {
            return Ok(());
        }
        ui_state_update_async(move |state| {
            state.screen_groups.retain(|group| group.uuid != uuid);
            state.screen_groups.push(saved);
        })
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Could not save the exposure mode");
            "The exposure mode is active, but Odyssey couldn't save it for next time. Select it again to retry.".to_owned()
        })?;
        Ok(())
    }
}

pub(super) fn exposure_request(preset: ScreenExposurePreset) -> Result<Request, String> {
    if !(100..=12_700).contains(&preset.exposure_us)
        || !preset.exposure_us.is_multiple_of(100)
        || !(1..=8).contains(&preset.gain)
    {
        return Err(
            "Use an exposure from 100 to 12,700 µs in steps of 100 µs, and a gain from 1 to 8."
                .into(),
        );
    }
    Ok(Request::SetTrackingExposure(TrackingExposure {
        exposure: (preset.exposure_us / 100) as u8,
        gain: preset.gain,
    }))
}

async fn apply(device: &VmDevice, preset: ScreenExposurePreset) -> Result<(), String> {
    send_exposure(device, exposure_request(preset)?)
        .await
        .map_err(|(_, message)| message)
}

pub(super) async fn send_exposure(
    device: &VmDevice,
    request: Request,
) -> Result<(), (bool, String)> {
    use odyssey_protocol::v1::Error;
    let result = tokio::time::timeout(CALL_TIMEOUT, device.request(request)).await;
    match result {
        Ok(Ok(Response::Ok)) => Ok(()),
        Ok(Err(odyssey_usb::Error::Device(Error::InvalidArgument))) => Err((
            true,
            "This exposure is too long for the tracker's frame rate. Shorten it and try again."
                .into(),
        )),
        Ok(Err(odyssey_usb::Error::Device(Error::Busy))) => Err((
            true,
            "The tracker is busy. Close the camera preview and try again.".into(),
        )),
        other => {
            tracing::warn!(?other, "Tracker did not confirm the exposure change");
            Err((false, "The tracker didn't confirm the exposure change. Check the connection and select the group again.".into()))
        }
    }
}

fn wire_power(power: MarkerPower) -> WirePower {
    match power {
        MarkerPower::Low => WirePower::Low,
        MarkerPower::High => WirePower::High,
    }
}

fn wire_mode(mode: ExposureMode) -> odyssey_hub_server_interface::ExposureMode {
    match mode {
        ExposureMode::Group => odyssey_hub_server_interface::ExposureMode::Group,
        ExposureMode::Auto => odyssey_hub_server_interface::ExposureMode::Auto,
        ExposureMode::Fixed => odyssey_hub_server_interface::ExposureMode::Fixed,
    }
}
