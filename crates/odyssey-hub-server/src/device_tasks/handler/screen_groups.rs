//! The screen group a tracker is in: which screens it follows, and the exposure and gain it needs
//! to see their markers.

use std::sync::Arc;
use std::time::Duration;

use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, ScreenGroup, ScreenGroups as SharedGroups, TrackerGroups,
};
use odyssey_hub_server_interface::ScreenGroupsReply;
use odyssey_protocol::Port;
use odyssey_protocol::v1::{Request, Response, TrackingExposure};
use odyssey_usb::device::VmDevice;
use tokio::sync::watch;
use tokio::time::Instant;

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::context::ScreenCalibrationList;
use crate::device_tasks::tracking::{DeviceTracker, ScreenScope};
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::{
    ScreenGroupStore, usable_group, wire_group, wire_mode, wire_power,
};

/// Pause before an exposure that didn't get through is sent again. Sending one stops the tracker's
/// reports for a moment.
pub(super) const EXPOSURE_RETRY_DELAY: Duration = Duration::from_secs(2);

/// A group's exposure, or the tracker's own after one, that the tracker doesn't have yet.
struct Failed {
    error: ExposureError,
    /// What the group wanted. `None` is the tracker's own.
    wanted: Option<ScreenExposurePreset>,
    /// `None` until something changes, because the tracker would refuse it again.
    retry_at: Option<Instant>,
}

pub(super) struct ScreenGroups {
    uuid: [u8; 6],
    shared: Arc<SharedGroups>,
    screens: Arc<ScreenCalibrationList>,
    /// `shared` as it applies to `screens`.
    groups: Vec<ScreenGroup>,
    /// The group the tracker is in. It can be gone or without a screen.
    group: Option<u32>,
    applied: Option<(u32, ScreenExposurePreset)>,
    mode: ExposureMode,
    supported: bool,
    failed: Option<Failed>,
    reply: watch::Sender<ScreenGroupsReply>,
}

/// The groups as they apply to `screens`, and the one that a tracker is in. When someone chose its
/// screens, those are one more group.
fn placed(
    uuid: [u8; 6],
    shared: &SharedGroups,
    screens: &ScreenCalibrationList,
) -> (Vec<ScreenGroup>, Option<u32>) {
    let screens = calibrated_screens(screens);
    let settled = shared.settled(&screens);
    let mut groups = settled.resolved(&screens);
    let chosen = settled.chosen(uuid, &screens);
    let group = chosen.as_ref().map(|chosen| chosen.id);
    groups.extend(chosen);
    (groups, group.or(settled.group_of(uuid)))
}

impl ScreenGroups {
    pub(super) fn new(
        uuid: [u8; 6],
        shared: Arc<SharedGroups>,
        screens: Arc<ScreenCalibrationList>,
    ) -> Self {
        let (groups, group) = placed(uuid, &shared, &screens);
        Self {
            uuid,
            groups,
            group,
            shared,
            screens,
            applied: None,
            mode: ExposureMode::Group,
            supported: false,
            failed: None,
            reply: watch::Sender::new(ScreenGroupsReply::default()),
        }
    }

    fn saved(&self) -> Option<&TrackerGroups> {
        self.shared.tracker(self.uuid)
    }

    /// The group the tracker is in, or the first with a screen when that one has none left. `None`
    /// when no group has a screen.
    fn active(&self) -> Option<&ScreenGroup> {
        usable_group(&self.groups, self.group)
    }

    /// Finds out what a tracker that just connected supports and gives it the exposure it should
    /// have. `held` is whether a calibration controls the exposure.
    pub(super) async fn restore(
        &mut self,
        device: Option<&VmDevice>,
        held: bool,
        tracker: &mut DeviceTracker,
        store: &ScreenGroupStore,
    ) {
        // A tracker that was here once stays where it is when others are moved.
        self.edit_saved(store, |_| {}).await;
        self.supported = false;
        self.mode = self
            .saved()
            .map_or(ExposureMode::Group, |saved| saved.exposure);
        self.applied = None;
        self.failed = None;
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
                if self.supported && !held {
                    self.undo_calibration(device, store).await;
                }
                if let Err(error) = send_exposure(device, Request::SetAutoExposure(auto)).await {
                    tracing::warn!(%error, "Could not restore the exposure mode");
                }
                if let Some(own) = self
                    .saved()
                    .and_then(|saved| saved.own)
                    .filter(|_| self.supported && !auto)
                    && let Err(error) = apply(device, own).await
                {
                    tracing::warn!(%error, "Could not restore the tracker's own exposure");
                }
            } else if let Some((group, preset)) = self.active_preset() {
                self.keep_own_exposure(device, store).await;
                match apply(device, preset).await {
                    Ok(()) => {
                        self.applied = Some((group, preset));
                        self.edit_saved(store, |saved| saved.note_replaced_by(Some(preset)))
                            .await;
                    }
                    Err(error) => self.failed(Some(preset), error),
                }
            } else if self.supported
                && let Err(error) = send_exposure(device, Request::SetAutoExposure(false)).await
            {
                // The tracker can have auto exposure saved from another computer.
                tracing::warn!(%error, "Could not turn off auto exposure");
            }
        }
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    /// Puts back what a calibration replaced when the tracker left before the calibration could.
    async fn undo_calibration(&mut self, device: &VmDevice, store: &ScreenGroupStore) {
        let Some(before) = self.before_calibration() else {
            return;
        };
        match apply(device, before).await {
            Ok(()) => {
                self.edit_saved(store, |saved| saved.before_calibration = None)
                    .await;
            }
            Err(error) => {
                tracing::warn!(%error, "Could not undo a calibration's exposure");
            }
        }
    }

    pub(super) fn before_calibration(&self) -> Option<ScreenExposurePreset> {
        self.saved()?.before_calibration
    }

    /// Remembers the tracker's own exposure and gain before a group's replace them.
    async fn keep_own_exposure(&mut self, device: &VmDevice, store: &ScreenGroupStore) {
        let reported = match read_configured(device, self.before_calibration()).await {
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
                tracing::warn!(%error, "Could not save what the tracker uses");
            }
        }
    }

    /// The tracker's own exposure and the group's that replaces it right now.
    pub(super) fn replaced_exposure(&self) -> Option<(ScreenExposurePreset, ScreenExposurePreset)> {
        let (_, group) = self.applied?;
        Some((self.saved()?.own?, group))
    }

    /// The exposure and gain of the group in use. `None` leaves the tracker on its own, because the
    /// group has none or the firmware can't take them.
    fn active_preset(&self) -> Option<(u32, ScreenExposurePreset)> {
        let group = self.active()?;
        Some((group.id, group.exposure.filter(|_| self.supported)?))
    }

    /// The screens to follow: the group's, or none when no group has a screen. Also none while
    /// the group's exposure and gain could not be set, because the tracker would then misread the
    /// markers.
    fn scope(&self) -> ScreenScope {
        let Some(group) = self.active() else {
            return ScreenScope::Inactive;
        };
        if self.mode == ExposureMode::Group && self.applied.is_none() && self.failed.is_some() {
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
            groups: self.groups.iter().map(wire_group).collect(),
            presets_supported: self.supported,
            detected_screens: Vec::new(),
            apply_error: self.failed.as_ref().map(|failed| failed.error.to_string()),
            chosen_screens: self
                .saved()
                .into_iter()
                .flat_map(|saved| &saved.screens)
                .copied()
                .map(u32::from)
                .collect(),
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
        (self.groups, self.group) = placed(self.uuid, &self.shared, &self.screens);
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
        self.failed = None;
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    fn failed(&mut self, wanted: Option<ScreenExposurePreset>, error: ExposureError) {
        self.applied = None;
        self.failed = Some(Failed {
            error,
            wanted,
            retry_at: (!error.is_final()).then(|| Instant::now() + EXPOSURE_RETRY_DELAY),
        });
    }

    /// Whether sending the exposure again has to wait. Every marker report asks, and most would
    /// otherwise stop the reports for another try.
    fn waits_to_retry(&self) -> bool {
        self.failed.as_ref().is_some_and(|failed| {
            failed.wanted == self.active_preset().map(|(_, preset)| preset)
                && failed.retry_at.is_none_or(|at| Instant::now() < at)
        })
    }

    /// The tracker may take what it refused before, now that its settings changed.
    pub(super) fn settings_changed(&mut self) {
        if let Some(failed) = &mut self.failed {
            failed.retry_at = Some(Instant::now());
        }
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
    fn refresh_screen_groups(&mut self) {
        self.screen_groups.refresh(
            self.context.screen_groups.current(),
            self.context.screen_calibrations.load_full(),
        );
    }

    /// Follows changed groups and calibrations. A calibration or the camera preview holds the
    /// exposure, so a change to it waits until they are done.
    pub(super) async fn sync_screen_groups(&mut self) {
        self.refresh_screen_groups();
        if self.exposure_in_use().is_ok()
            && !self.packet_links().is_empty()
            && !self.screen_groups.waits_to_retry()
            && let Err(error) = self.apply_group_exposure().await
        {
            tracing::warn!(error, "Could not apply the screen group's exposure");
        }
        let scope = self.screen_groups.scope();
        if self.tracker.screen_scope() != scope {
            self.tracker.select_screen_scope(scope);
            self.screen_groups.publish();
        }
    }

    /// Brings the tracker in line with its group and says why it couldn't. Its screens have to be
    /// checked again.
    pub(super) async fn follow_screen_group(&mut self) -> Result<(), String> {
        self.refresh_screen_groups();
        let result = self.apply_group_exposure().await;
        self.tracker.select_screen_scope(self.screen_groups.scope());
        self.screen_groups.publish();
        result
    }

    /// Sends the tracker its group's exposure and gain, or its own when the group has none.
    async fn apply_group_exposure(&mut self) -> Result<(), String> {
        let groups = &mut self.screen_groups;
        if groups.mode != ExposureMode::Group || !groups.supported {
            groups.failed = None;
            return Ok(());
        }
        let wanted = groups.active_preset();
        let applied = groups.applied.map(|(_, preset)| preset);
        if groups.failed.is_none()
            && wanted.map(|(_, preset)| preset) == applied
            && !self.has_leftover_exposure()
        {
            self.screen_groups.applied = wanted;
            return Ok(());
        }
        self.exposure_in_use()?;
        let mut saved = self.saved_groups();
        if applied.is_none() {
            let link = self.packet_links().first().cloned();
            if link.is_none() && wanted.is_some() {
                return Err("Reconnect the tracker before you move it to another screen.".into());
            }
            if let Some(link) = link {
                match read_configured(&link, saved.before_calibration).await {
                    Ok(own) => saved.note_own(own),
                    Err(error) => {
                        tracing::warn!(error, "Could not read the tracker's own exposure");
                    }
                }
                self.remember_groups(saved.clone());
            }
        }
        let target = match wanted {
            Some((_, preset)) => Some(preset),
            // The group's stays in the tracker until its own is back, also after a failed try.
            None => saved.own.filter(|_| saved.is_replaced()),
        };
        if let Some(target) = target
            && let Err(error) = self.write_exposure(target).await
        {
            self.screen_groups
                .failed(wanted.map(|(_, preset)| preset), error);
            return Err(error.into());
        }
        saved.note_replaced_by(wanted.map(|(_, preset)| preset));
        self.remember_groups(saved);
        self.screen_groups.applied = wanted;
        self.screen_groups.failed = None;
        // Streams restarted with another exposure see the markers anew.
        self.tracker.select_screen_scope(self.screen_groups.scope());
        self.screen_groups.publish();
        save(&self.context.screen_groups).await
    }

    /// Whether the tracker came back with the exposure of a group it is no longer in, or with a
    /// calibration's.
    fn has_leftover_exposure(&self) -> bool {
        let groups = &self.screen_groups;
        self.held_exposure.is_none()
            && !self.packet_links().is_empty()
            && groups.saved().is_some_and(|saved| {
                saved.before_calibration.is_some()
                    || (saved.replaced_by.is_some() && groups.active_preset().is_none())
            })
    }

    /// Remembers what a calibration replaced in case the tracker disconnects before it is put
    /// back. `None` once it is.
    pub(super) async fn remember_before_calibration(
        &mut self,
        before: Option<ScreenExposurePreset>,
    ) {
        let mut saved = self.saved_groups();
        if !self.screen_groups.supported || saved.before_calibration == before {
            return;
        }
        saved.before_calibration = before;
        self.remember_groups(saved);
        // Saving logs why it failed. The calibration works all the same.
        let _ = save(&self.context.screen_groups).await;
    }

    /// Shares this tracker's choice, without telling subscribers yet.
    fn remember_groups(&mut self, saved: TrackerGroups) {
        if self.screen_groups.saved() != Some(&saved) {
            self.context.screen_groups.set_tracker(saved);
            self.screen_groups.shared = self.context.screen_groups.current();
        }
    }

    fn saved_groups(&self) -> TrackerGroups {
        self.screen_groups
            .saved()
            .cloned()
            .unwrap_or_else(|| TrackerGroups::new(self.device.uuid))
    }

    /// Why the exposure can't change right now, if so.
    fn exposure_in_use(&self) -> Result<(), String> {
        if self.held_exposure.is_some() {
            return Err("A calibration controls this tracker's exposure right now.".into());
        }
        if self.image_session.is_some() || self.image_reboot_required {
            return Err(
                "Close the camera preview and restore tracking before changing the exposure."
                    .into(),
            );
        }
        Ok(())
    }

    /// Chooses where the tracker takes its exposure from and saves the choice. A group with no
    /// saved exposure can't supply one, so the tracker keeps its own until it does.
    pub(super) async fn set_exposure_mode(&mut self, mode: ExposureMode) -> Result<(), String> {
        self.exposure_in_use()?;
        self.refresh_screen_groups();
        if mode == ExposureMode::Group && self.screen_groups.mode == ExposureMode::Group {
            return self.follow_screen_group().await;
        }
        let mut saved = self.saved_groups();
        let leaves_group = self.screen_groups.applied.is_some();
        if mode != ExposureMode::Group
            && (leaves_group || mode == ExposureMode::Fixed)
            && let Some(own) = saved.own
        {
            // Setting it also turns off auto exposure, so the tracker is on its own values even
            // when turning auto exposure on fails below.
            self.write_exposure(own).await?;
            saved.note_replaced_by(None);
            saved.exposure = ExposureMode::Fixed;
            self.remember_groups(saved.clone());
            self.screen_groups
                .leave_group_exposure(ExposureMode::Fixed, &mut self.tracker);
        }
        if mode != ExposureMode::Group || self.screen_groups.active_preset().is_none() {
            self.set_firmware_auto_exposure(mode == ExposureMode::Auto)
                .await?;
        }
        saved.exposure = mode;
        self.remember_groups(saved);
        self.screen_groups
            .leave_group_exposure(mode, &mut self.tracker);
        let followed = if mode == ExposureMode::Group {
            self.follow_screen_group().await
        } else {
            Ok(())
        };
        save(&self.context.screen_groups).await?;
        followed
    }

    /// Gives the tracker an exposure and gain of its own, whatever its group uses.
    pub(super) async fn set_own_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), String> {
        self.exposure_in_use()?;
        self.refresh_screen_groups();
        self.write_exposure(preset).await?;
        let mut saved = self.saved_groups();
        saved.own = Some(preset);
        saved.note_replaced_by(None);
        saved.exposure = ExposureMode::Fixed;
        self.remember_groups(saved);
        self.screen_groups
            .leave_group_exposure(ExposureMode::Fixed, &mut self.tracker);
        save(&self.context.screen_groups).await
    }

    async fn write_exposure(&mut self, preset: ScreenExposurePreset) -> Result<(), ExposureError> {
        let request = exposure_request(preset)?;
        let links = self.packet_links();
        let link = links
            .first()
            .or(self.connections.control_device.as_ref())
            .cloned()
            .ok_or(ExposureError::NoLink)?;
        self.pause_sensor_streams(&links, "exposure change").await;
        let result = send_exposure(&link, request).await;
        self.stream_timers.arm_resume();
        result
    }

    /// Changes the exposure and gain kept for the tracker. While a group's are in use, it takes
    /// effect when the tracker leaves them.
    pub(super) async fn edit_own_exposure(
        &mut self,
        edit: impl FnOnce(&mut ScreenExposurePreset),
    ) -> Result<(), String> {
        let mut saved = self.saved_groups();
        let Some(own) = &mut saved.own else {
            return Ok(());
        };
        edit(own);
        self.remember_groups(saved);
        save(&self.context.screen_groups).await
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
            tracing::warn!(%error, "Could not put the screen group's exposure back");
            self.screen_groups.failed(Some(group), error);
            self.tracker.select_screen_scope(self.screen_groups.scope());
            self.screen_groups.publish();
        }
    }
}

const GROUP_NOT_SAVED: &str =
    "The change is active, but Odyssey couldn't save it for next time. Make it again to retry.";

async fn save(groups: &ScreenGroupStore) -> Result<(), String> {
    groups.save().await.map_err(|error| {
        tracing::warn!(%error, "Could not save the screen groups");
        GROUP_NOT_SAVED.to_owned()
    })
}

/// Why no tracker can use this exposure and gain, if so.
pub(crate) fn check_exposure(preset: ScreenExposurePreset) -> Result<(), String> {
    exposure_request(preset)?;
    Ok(())
}

pub(super) fn exposure_request(preset: ScreenExposurePreset) -> Result<Request, ExposureError> {
    if !(100..=12_700).contains(&preset.exposure_us)
        || !preset.exposure_us.is_multiple_of(100)
        || !(1..=8).contains(&preset.gain)
    {
        return Err(ExposureError::OutOfRange);
    }
    Ok(Request::SetTrackingExposure(TrackingExposure {
        exposure: (preset.exposure_us / 100) as u8,
        gain: preset.gain,
    }))
}

/// The exposure and gain someone set, from the registers that auto exposure doesn't move. While a
/// calibration's are in there, that is what the tracker had `before_calibration`.
async fn read_configured(
    device: &VmDevice,
    before_calibration: Option<ScreenExposurePreset>,
) -> Result<ScreenExposurePreset, String> {
    if let Some(before) = before_calibration {
        return Ok(before);
    }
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

async fn apply(device: &VmDevice, preset: ScreenExposurePreset) -> Result<(), ExposureError> {
    send_exposure(device, exposure_request(preset)?).await
}

/// Why the tracker doesn't have an exposure that it should.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ExposureError {
    #[error("Use an exposure from 100 to 12,700 µs in steps of 100 µs, and a gain from 1 to 8.")]
    OutOfRange,
    #[error("This exposure is too long for the tracker's frame rate. Shorten it and try again.")]
    TooLong,
    #[error("The tracker is busy. Close the camera preview and try again.")]
    Busy,
    /// It may have taken it all the same.
    #[error("The tracker didn't confirm the exposure change. Check the connection and try again.")]
    Unconfirmed,
    #[error("Reconnect the tracker before changing its exposure.")]
    NoLink,
}

impl ExposureError {
    /// Whether another try ends the same until the exposure or the tracker's settings change.
    const fn is_final(self) -> bool {
        matches!(self, Self::OutOfRange | Self::TooLong)
    }
}

impl From<ExposureError> for String {
    fn from(error: ExposureError) -> Self {
        error.to_string()
    }
}

pub(super) async fn send_exposure(
    device: &VmDevice,
    request: Request,
) -> Result<(), ExposureError> {
    use odyssey_protocol::v1::Error;
    let result = tokio::time::timeout(CALL_TIMEOUT, device.request(request)).await;
    match result {
        Ok(Ok(Response::Ok)) => Ok(()),
        Ok(Err(odyssey_usb::Error::Device(Error::InvalidArgument))) => Err(ExposureError::TooLong),
        Ok(Err(odyssey_usb::Error::Device(Error::Busy))) => Err(ExposureError::Busy),
        other => {
            tracing::warn!(?other, "Tracker did not confirm the exposure change");
            Err(ExposureError::Unconfirmed)
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_common::{MarkerPower, ScreenCalibration};

    use super::*;

    #[test]
    fn a_tracker_follows_only_the_screens_it_is_on() {
        let screen = |marker_power| ScreenCalibration {
            rotation: nalgebra::UnitQuaternion::identity(),
            homography: nalgebra::Matrix3::identity(),
            object_points: [nalgebra::Point3::origin(); odyssey_common::MARKER_PATTERN_LEN],
            marker_power,
            surface: None,
        };
        let scope = |powers: &[MarkerPower]| {
            let screens = (0..).zip(powers.iter().copied().map(screen)).collect();
            ScreenGroups::new([0; 6], Arc::default(), Arc::new(screens)).scope()
        };
        let on = |ids: &[u8]| ScreenScope::Screens(ids.iter().copied().collect());
        assert_eq!(scope(&[]), ScreenScope::Inactive);
        assert_eq!(scope(&[MarkerPower::Low, MarkerPower::High]), on(&[0]));
        // These have the same markers in the same places.
        assert_eq!(scope(&[MarkerPower::Low, MarkerPower::Low]), on(&[0]));
    }
}
