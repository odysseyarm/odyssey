//! The screen group a tracker uses: which screens it follows, and the exposure and gain it needs
//! to see their markers.

use std::sync::Arc;

use odyssey_common::MarkerPower;
use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, ScreenGroup, ScreenGroups as SharedGroups, TrackerGroups,
};
use odyssey_hub_server_interface::ScreenGroupsReply;
use odyssey_protocol::Port;
use odyssey_protocol::v1::{Request, Response, TrackingExposure};
use odyssey_usb::device::VmDevice;
use tokio::sync::watch;

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::context::ScreenCalibrationList;
use crate::device_tasks::tracking::{DeviceTracker, ScreenScope};
use crate::screen_group_store::{
    ScreenGroupStore, screen_powers, wire_group, wire_mode, wire_power,
};

/// Which group a request means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GroupChoice {
    Id(u32),
    /// The first group with this marker power, for clients that don't know about named groups.
    Power(MarkerPower),
}

pub(super) struct ScreenGroups {
    uuid: [u8; 6],
    shared: Arc<SharedGroups>,
    screens: Arc<ScreenCalibrationList>,
    /// `shared` as it applies to `screens`.
    groups: Vec<ScreenGroup>,
    applied: Option<(u32, ScreenExposurePreset)>,
    mode: ExposureMode,
    supported: bool,
    error: Option<String>,
    reply: watch::Sender<ScreenGroupsReply>,
}

impl ScreenGroups {
    pub(super) fn new(
        uuid: [u8; 6],
        shared: Arc<SharedGroups>,
        screens: Arc<ScreenCalibrationList>,
    ) -> Self {
        Self {
            uuid,
            groups: shared.resolved(&screen_powers(&screens)),
            shared,
            screens,
            applied: None,
            mode: ExposureMode::Group,
            supported: false,
            error: None,
            reply: watch::Sender::new(ScreenGroupsReply::default()),
        }
    }

    fn saved(&self) -> Option<&TrackerGroups> {
        self.shared.tracker(self.uuid)
    }

    /// The group in use: the one the user chose, or the first with a screen when that one was
    /// removed, has no screen left, or was never chosen. `None` when no group has a screen.
    fn active(&self) -> Option<&ScreenGroup> {
        let mut usable = self.groups.iter().filter(|group| !group.screens.is_empty());
        let chosen = self.saved().and_then(|saved| saved.active);
        usable
            .clone()
            .find(|group| Some(group.id) == chosen)
            .or_else(|| usable.next())
    }

    pub(super) async fn restore(
        &mut self,
        device: Option<&VmDevice>,
        tracker: &mut DeviceTracker,
        store: &ScreenGroupStore,
    ) {
        self.supported = false;
        self.mode = self
            .saved()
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
            } else if let Some((group, preset)) = self.active_preset() {
                if self.supported {
                    self.keep_own_exposure(device, store).await;
                    match apply(device, preset).await {
                        Ok(()) => {
                            self.applied = Some((group, preset));
                            self.edit_saved(store, |saved| saved.replaced_by = Some(preset))
                                .await;
                        }
                        Err(error) => self.error = Some(error),
                    }
                } else {
                    self.error = Some(
                        "Update the tracker's firmware to use the exposure and gain saved for this screen group."
                            .into(),
                    );
                }
            } else if self.supported
                && let Err((_, error)) =
                    send_exposure(device, Request::SetAutoExposure(false)).await
            {
                // The tracker can have auto exposure saved from another computer.
                tracing::warn!(%error, "Could not turn off auto exposure");
            }
        }
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    /// Remembers the tracker's own exposure and gain before a group's replace them.
    async fn keep_own_exposure(&mut self, device: &VmDevice, store: &ScreenGroupStore) {
        let reported = match read_configured(device).await {
            Ok(reported) => reported,
            Err(error) => {
                tracing::warn!(%error, "Could not read the tracker's own exposure");
                return;
            }
        };
        self.edit_saved(store, |saved| saved.note_own(reported))
            .await;
    }

    async fn edit_saved(
        &mut self,
        store: &ScreenGroupStore,
        edit: impl FnOnce(&mut TrackerGroups),
    ) {
        let mut saved = self
            .saved()
            .cloned()
            .unwrap_or_else(|| TrackerGroups::new(self.uuid));
        edit(&mut saved);
        if self.saved() != Some(&saved) {
            store.set_tracker(saved);
            self.shared = store.current();
            if let Err(error) = store.save().await {
                tracing::warn!(%error, "Could not save the tracker's own exposure");
            }
        }
    }

    /// The tracker's own exposure and the group's that replaces it right now.
    pub(super) fn replaced_exposure(&self) -> Option<(ScreenExposurePreset, ScreenExposurePreset)> {
        let (_, group) = self.applied?;
        Some((self.saved()?.own?, group))
    }

    /// The exposure and gain saved for the group in use. A group without any leaves the tracker
    /// on its own settings.
    fn active_preset(&self) -> Option<(u32, ScreenExposurePreset)> {
        let group = self.active()?.id;
        Some((group, self.preset(group)?))
    }

    /// The exposure and gain this tracker uses for a group: what it saved, or what every tracker
    /// shares. A tracker that can't apply one doesn't count the shared one as missing.
    fn preset(&self, group: u32) -> Option<ScreenExposurePreset> {
        self.saved()
            .and_then(|saved| saved.preset(group))
            .or_else(|| self.shared_preset(group).filter(|_| self.supported))
    }

    fn shared_preset(&self, group: u32) -> Option<ScreenExposurePreset> {
        self.groups.iter().find(|known| known.id == group)?.exposure
    }

    /// The screens to follow: the group's, or none when no group has a screen. Also none while
    /// the group's exposure and gain could not be set, because the tracker would then misread the
    /// markers.
    fn scope(&self) -> ScreenScope {
        let Some(group) = self.active() else {
            return ScreenScope::Inactive;
        };
        if self.mode == ExposureMode::Group && self.applied.is_none() && self.error.is_some() {
            return ScreenScope::Inactive;
        }
        ScreenScope::Screens(group.screens.iter().copied().collect())
    }

    /// Tells subscribers about the groups. Screens have to be checked again.
    fn publish(&self) {
        let active = self
            .active()
            .filter(|_| self.scope() != ScreenScope::Inactive);
        self.reply.send_replace(ScreenGroupsReply {
            active_power: active.map(|group| i32::from(wire_power(group.marker_power))),
            active_group: active.map(|group| group.id),
            exposure_mode: wire_mode(self.mode).into(),
            groups: self
                .groups
                .iter()
                .map(|group| wire_group(group, self.saved()))
                .collect(),
            presets_supported: self.supported,
            detected_screens: Vec::new(),
            apply_error: self.error.clone(),
        });
    }

    /// Takes over changed groups or calibrations.
    pub(super) fn refresh(
        &mut self,
        shared: Arc<SharedGroups>,
        screens: Arc<ScreenCalibrationList>,
    ) {
        let calibrated = !Arc::ptr_eq(&self.screens, &screens);
        if !calibrated && Arc::ptr_eq(&self.shared, &shared) {
            return;
        }
        let before = self.active().map(|group| group.id);
        self.shared = shared;
        self.screens = screens;
        self.groups = self.shared.resolved(&screen_powers(&self.screens));
        let checked = self.reply.borrow().detected_screens.clone();
        self.publish();
        // A renamed group is still checked. A new calibration or another group isn't.
        if !calibrated && self.active().map(|group| group.id) == before {
            self.reply
                .send_modify(|reply| reply.detected_screens = checked);
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<ScreenGroupsReply> {
        self.reply.subscribe()
    }

    /// Takes the exposure from somewhere other than the group. The group stays active, so its
    /// screens stay tracked.
    fn leave_group_exposure(&mut self, mode: ExposureMode, tracker: &mut DeviceTracker) {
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
    /// Follows changed groups and calibrations. When the group in use is gone or has no screen
    /// left, the tracker moves to the first group that has one.
    pub(super) async fn sync_screen_groups(&mut self) {
        self.screen_groups.refresh(
            self.context.screen_groups.current(),
            self.context.screen_calibrations.load_full(),
        );
        let active = self.screen_groups.active().map(|group| group.id);
        // A calibration or the camera preview holds the exposure. The move waits for it.
        let held = self.held_exposure.is_some()
            || self.image_session.is_some()
            || self.image_reboot_required;
        if !held
            && let Some((applied, _)) = self.screen_groups.applied
            && let Some(active) = active.filter(|active| *active != applied)
            && let Err(error) = self
                .activate_screen_group(GroupChoice::Id(active), None)
                .await
        {
            tracing::warn!(error, "Could not move to another screen group");
            self.screen_groups.applied = None;
            self.screen_groups.error = Some(error);
        }
        let scope = self.screen_groups.scope();
        if self.tracker.screen_scope() != scope {
            self.tracker.select_screen_scope(scope);
            self.screen_groups.publish();
        }
    }

    pub(super) async fn activate_screen_group(
        &mut self,
        choice: GroupChoice,
        preset: Option<ScreenExposurePreset>,
    ) -> Result<(), String> {
        self.screen_groups.refresh(
            self.context.screen_groups.current(),
            self.context.screen_calibrations.load_full(),
        );
        let group = self
            .screen_groups
            .groups
            .iter()
            .find(|group| match choice {
                GroupChoice::Id(id) => group.id == id,
                GroupChoice::Power(power) => group.marker_power == power,
            })
            .ok_or("This group no longer exists.")?;
        if group.screens.is_empty() {
            return Err("Add a calibrated screen to this group first.".into());
        }
        let group = group.id;
        if self.image_session.is_some() || self.image_reboot_required {
            return Err(
                "Close the camera preview and restore tracking before switching screen groups."
                    .into(),
            );
        }
        if !self.screen_groups.supported && preset.is_some() {
            return Err(
                "Update the tracker's firmware to set exposure and gain for a screen group.".into(),
            );
        }
        let mut saved = self
            .screen_groups
            .saved()
            .cloned()
            .unwrap_or_else(|| TrackerGroups::new(self.device.uuid));
        // Switching groups moves only the tracked screens while exposure is released, or when the
        // tracker can't change it. Selecting the active group again applies its exposure.
        let released = preset.is_none()
            && self.screen_groups.mode != ExposureMode::Group
            && self.screen_groups.active().map(|active| active.id) != Some(group);
        if released || !self.screen_groups.supported {
            saved.active = Some(group);
            self.remember_groups(saved);
            self.screen_groups.error = None;
            self.tracker.select_screen_scope(self.screen_groups.scope());
            self.screen_groups.publish();
            return save(&self.context.screen_groups, GROUP_NOT_SAVED).await;
        }
        let applied = self.screen_groups.applied.map(|(_, preset)| preset);
        let mut own = Err("Couldn't read the tracker's exposure. Try again.".to_owned());
        if applied.is_none() {
            // The group's exposure is about to replace the tracker's own.
            let links = self.packet_links();
            let link = links
                .first()
                .ok_or("Reconnect the tracker before switching screen groups.")?;
            own = read_configured(link).await;
            match &own {
                Ok(own) => saved.note_own(*own),
                Err(error) => tracing::warn!(error, "Could not read the tracker's own exposure"),
            }
        }
        let preset = match preset
            .or_else(|| self.screen_groups.preset(group))
            .or(applied)
        {
            Some(preset) => preset,
            None => own?,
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
                    self.tracker.select_screen_scope(self.screen_groups.scope());
                    self.screen_groups.publish();
                }
                return Err(error);
            }
        }
        saved.activate(group, preset);
        if self.screen_groups.shared_preset(group) == Some(preset) {
            // Nothing sets this tracker apart, so it keeps following what every tracker shares.
            saved.presets.retain(|saved| saved.group != group);
        }
        saved.replaced_by = Some(preset);
        self.remember_groups(saved);
        self.screen_groups.applied = Some((group, preset));
        self.screen_groups.mode = ExposureMode::Group;
        self.screen_groups.error = None;
        let scope = self.screen_groups.scope();
        if exposure_changed || self.tracker.screen_scope() != scope {
            self.tracker.select_screen_scope(scope);
        }
        self.screen_groups.publish();
        save(&self.context.screen_groups, GROUP_NOT_SAVED).await
    }

    /// Shares this tracker's choice, without telling subscribers yet.
    fn remember_groups(&mut self, saved: TrackerGroups) {
        self.context.screen_groups.set_tracker(saved);
        self.screen_groups.shared = self.context.screen_groups.current();
    }

    /// Chooses where the tracker takes its exposure from and saves the choice. A group with no
    /// saved exposure can't supply one, so the tracker keeps its own until it does.
    pub(super) async fn set_exposure_mode(&mut self, mode: ExposureMode) -> Result<(), String> {
        if self.held_exposure.is_some() {
            return Err("A calibration controls this tracker's exposure right now.".into());
        }
        self.screen_groups.refresh(
            self.context.screen_groups.current(),
            self.context.screen_calibrations.load_full(),
        );
        if mode == ExposureMode::Group {
            if self.screen_groups.supported
                && let Some((active, _)) = self.screen_groups.active_preset()
            {
                return self
                    .activate_screen_group(GroupChoice::Id(active), None)
                    .await;
            }
            if self.screen_groups.mode == ExposureMode::Group
                && self.screen_groups.applied.is_none()
            {
                return Ok(());
            }
        }
        let mut saved = self
            .screen_groups
            .saved()
            .cloned()
            .unwrap_or_else(|| TrackerGroups::new(self.device.uuid));
        if self.screen_groups.replaced_exposure().is_some()
            && let Some(own) = saved.own.take()
        {
            // Setting it also turns off auto exposure, so the tracker is on its own values even
            // when turning auto exposure on fails below.
            self.write_exposure(own).await?;
            saved.replaced_by = None;
            saved.exposure = ExposureMode::Fixed;
            self.remember_groups(saved.clone());
            self.screen_groups
                .leave_group_exposure(ExposureMode::Fixed, &mut self.tracker);
        }
        self.set_firmware_auto_exposure(mode == ExposureMode::Auto)
            .await?;
        saved.exposure = mode;
        self.remember_groups(saved);
        self.screen_groups
            .leave_group_exposure(mode, &mut self.tracker);
        save(&self.context.screen_groups, MODE_NOT_SAVED).await
    }

    async fn write_exposure(&mut self, preset: ScreenExposurePreset) -> Result<(), String> {
        let request = exposure_request(preset)?;
        let links = self.packet_links();
        let link = links
            .first()
            .or(self.connections.control_device.as_ref())
            .cloned()
            .ok_or("Reconnect the tracker before changing its exposure.")?;
        self.pause_sensor_streams(&links, "exposure change").await;
        let result = send_exposure(&link, request).await;
        self.stream_timers.arm_resume();
        result.map_err(|(_, message)| message)
    }

    /// Changes the tracker's own exposure while a group's is in use. It takes effect when the
    /// tracker leaves the group's.
    pub(super) async fn edit_own_exposure(
        &mut self,
        edit: impl FnOnce(&mut ScreenExposurePreset),
    ) -> Result<(), String> {
        let Some(mut saved) = self.screen_groups.saved().cloned() else {
            return Err("The tracker's settings changed. Try again.".into());
        };
        if let Some(own) = &mut saved.own {
            edit(own);
        }
        self.remember_groups(saved);
        save(
            &self.context.screen_groups,
            "Odyssey couldn't save the exposure. Try again.",
        )
        .await
    }

    /// Runs before the tracker saves its settings. It saves the exposure it is using, so a group's
    /// has to make way for its own first. Returns what to put back.
    pub(super) async fn own_exposure_for_saving(
        &mut self,
    ) -> Result<Option<ScreenExposurePreset>, String> {
        let Some((own, group)) = self.screen_groups.replaced_exposure() else {
            return Ok(None);
        };
        self.write_exposure(own).await?;
        Ok(Some(group))
    }

    pub(super) async fn restore_group_exposure(&mut self, group: ScreenExposurePreset) {
        if let Err(error) = self.write_exposure(group).await {
            tracing::warn!(error, "Could not put the screen group's exposure back");
            self.screen_groups.applied = None;
            self.screen_groups.error = Some(error);
            self.tracker.select_screen_scope(self.screen_groups.scope());
            self.screen_groups.publish();
        }
    }
}

const GROUP_NOT_SAVED: &str =
    "The group is active, but Odyssey couldn't save it for next time. Select it again to retry.";
const MODE_NOT_SAVED: &str = "The exposure mode is active, but Odyssey couldn't save it for next time. Select it again to retry.";

async fn save(groups: &ScreenGroupStore, failure: &str) -> Result<(), String> {
    groups.save().await.map_err(|error| {
        tracing::warn!(%error, "Could not save the screen groups");
        failure.to_owned()
    })
}

/// Why no tracker can use this exposure and gain, if so.
pub(crate) fn check_exposure(preset: ScreenExposurePreset) -> Result<(), String> {
    exposure_request(preset).map(|_request| ())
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

/// The exposure and gain someone set, from the registers that auto exposure doesn't move.
async fn read_configured(device: &VmDevice) -> Result<ScreenExposurePreset, String> {
    call_with_timeout(CALL_TIMEOUT, "Reading tracker exposure", async {
        let exposure = device
            .read_register(Port::Wf, CONFIGURED_BANK, EXPOSURE_REGISTER)
            .await?;
        let gain = device
            .read_register(Port::Wf, CONFIGURED_BANK, GAIN_REGISTER)
            .await?;
        Ok::<_, odyssey_usb::Error>(ScreenExposurePreset {
            exposure_us: exposure_us(exposure),
            gain,
        })
    })
    .await
}

/// Exposure register: bits 6:0 are the time in 100 µs steps, bit 7 is the LED flag.
pub(super) const EXPOSURE_REGISTER: u8 = 0x67;
pub(super) const GAIN_REGISTER: u8 = 0x68;
/// Bank 0xff of the Wf port reads back the configured values rather than the live ones.
pub(super) const CONFIGURED_BANK: u8 = 0xff;
const LED_ALWAYS_ON: u8 = 0x80;

/// The sensor exposes 1000 µs for a register value of 0, the same as for 10.
pub(super) fn exposure_us(register: u8) -> u16 {
    match register & !LED_ALWAYS_ON {
        0 => 1000,
        units => u16::from(units) * 100,
    }
}

pub(super) fn exposure_register(exposure_us: u16) -> u8 {
    LED_ALWAYS_ON | (exposure_us / 100).clamp(1, 127) as u8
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

#[cfg(test)]
mod tests {
    use odyssey_common::ScreenCalibration;

    use super::*;

    #[test]
    fn a_screen_outside_every_group_is_not_followed() {
        let screens: Arc<ScreenCalibrationList> = Arc::new(
            [(
                0,
                ScreenCalibration {
                    rotation: nalgebra::UnitQuaternion::identity(),
                    homography: nalgebra::Matrix3::identity(),
                    object_points: [nalgebra::Point3::origin(); odyssey_common::MARKER_PATTERN_LEN],
                    marker_power: MarkerPower::Low,
                    surface: None,
                },
            )]
            .into_iter()
            .collect(),
        );
        let powers = screen_powers(&screens);
        let mut shared = SharedGroups::default();
        let follow = |shared: &SharedGroups| {
            ScreenGroups::new([0; 6], Arc::new(shared.clone()), Arc::clone(&screens)).scope()
        };
        assert_eq!(
            follow(&shared),
            ScreenScope::Screens([0].into_iter().collect())
        );
        shared
            .save_group(Some(1), "Low power", MarkerPower::Low, &[], &powers)
            .expect("a group can be empty");
        assert_eq!(follow(&shared), ScreenScope::Inactive);
    }
}
