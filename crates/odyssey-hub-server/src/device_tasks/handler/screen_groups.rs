//! The screen group a tracker is in: which screens it follows, and the exposure and gain it needs
//! to see their markers.

use std::sync::Arc;
use std::time::Duration;

use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, ScreenGroup, ScreenGroups as SharedGroups, TrackerGroups,
};
use odyssey_hub_server_interface::{self as wire, ScreenGroupsReply};
use odyssey_protocol::Port;
use odyssey_protocol::pag7665::{
    CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure, GAIN_REGISTER, Gain,
};
use odyssey_protocol::v1::{Request, Response, TrackingExposure};
use odyssey_usb::device::VmDevice;
use tokio::sync::watch;
use tokio::time::Instant;

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::context::Calibrations;
use crate::device_tasks::tracking::{DeviceTracker, ScreenScope};
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::{ScreenGroupStore, usable_group, wire_group};

/// Pause before an exposure that didn't get through is sent again. Sending one stops the tracker's
/// reports for a moment.
pub(super) const EXPOSURE_RETRY_DELAY: Duration = Duration::from_secs(2);

/// An exposure that the tracker should have and doesn't, or may not have.
struct Failed {
    error: ExposureError,
    /// The group's then. `None` when it had none.
    wanted: Option<ScreenExposurePreset>,
    /// `None` until something changes, because the tracker would refuse it again.
    retry_at: Option<Instant>,
}

/// What the hub last gave the tracker.
enum GivenExposure {
    /// Nothing of a group's, so it has its own.
    Own,
    Group(ScreenExposurePreset),
    Failed(Failed),
}

pub(super) struct ScreenGroups {
    uuid: [u8; 6],
    shared: Arc<SharedGroups>,
    screens: Arc<Calibrations>,
    /// `shared` as it applies to `screens`.
    groups: Vec<ScreenGroup>,
    /// The group the tracker is in. It can be gone or without a screen.
    group: Option<u32>,
    /// What Odyssey remembers about the tracker. `None` before it first connects.
    saved: Option<TrackerGroups>,
    exposure: GivenExposure,
    mode: ExposureMode,
    supported: bool,
    reply: watch::Sender<ScreenGroupsReply>,
}

/// The groups as they apply to `screens`, and the one that a tracker is in. When someone chose its
/// screens, those are one more group.
fn placed(
    uuid: [u8; 6],
    shared: &SharedGroups,
    screens: &Calibrations,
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
        screens: Arc<Calibrations>,
    ) -> Self {
        let (groups, group) = placed(uuid, &shared, &screens);
        Self {
            uuid,
            groups,
            group,
            saved: shared.tracker(uuid).cloned(),
            shared,
            screens,
            exposure: GivenExposure::Own,
            mode: ExposureMode::Group,
            supported: false,
            reply: watch::Sender::new(ScreenGroupsReply::default()),
        }
    }

    fn saved(&self) -> Option<&TrackerGroups> {
        self.saved.as_ref()
    }

    /// The group the tracker is in, or the first with a screen when that one has none left. `None`
    /// when no group has a screen.
    fn active(&self) -> Option<&ScreenGroup> {
        usable_group(&self.groups, self.group)
    }

    /// Finds out what a tracker that just connected supports and gives it the exposure it should
    /// have.
    pub(super) async fn restore(
        &mut self,
        device: Option<&VmDevice>,
        tracker: &mut DeviceTracker,
        store: &ScreenGroupStore,
    ) {
        // A tracker that was here once stays where it is when others are moved.
        self.edit_saved(store, |_| {}).await;
        self.mode = self
            .saved()
            .map_or(ExposureMode::Group, |saved| saved.exposure);
        self.exposure = GivenExposure::Own;
        let device = device.filter(|device| device.control_ready());
        if device.is_none() {
            self.supported = false;
        }
        if let Some(device) = device {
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
                // What it said on an earlier link still holds.
                Err(error) => tracing::warn!(%error, "Could not discover screen group support"),
            }
            if self.mode != ExposureMode::Group {
                if let Err(error) = self.settle_own(device, store).await {
                    tracing::warn!(%error, "Could not restore the tracker's own exposure");
                    if self.supported {
                        self.failed(error);
                    }
                }
            } else if let Some(preset) = self.active_preset() {
                self.keep_own_exposure(device, store).await;
                match self.send(device, store, preset).await {
                    Ok(()) => {
                        self.exposure = GivenExposure::Group(preset);
                        self.edit_saved(store, |saved| saved.note_replaced_by(Some(preset)))
                            .await;
                    }
                    Err(error) => self.failed(error),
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

    /// Brings a tracker that doesn't use a group's exposure in line with its mode: first its own
    /// exposure or what a calibration replaced, then auto exposure on or off.
    async fn settle_own(
        &mut self,
        device: &VmDevice,
        store: &ScreenGroupStore,
    ) -> Result<(), ExposureError> {
        let auto = self.mode == ExposureMode::Auto;
        if self.supported {
            let exposure = self.saved().and_then(|saved| {
                if auto {
                    // Auto exposure moves the values, so they matter only if others replaced them.
                    let own = saved.own.filter(|_| saved.unconfirmed.is_some());
                    saved.before_calibration.or(own)
                } else {
                    saved.own.or(saved.before_calibration)
                }
            });
            if let Some(exposure) = exposure {
                self.send(device, store, exposure).await?;
            }
        }
        // The exposure turns auto exposure off, so this comes after it.
        send_exposure(device, Request::SetAutoExposure(auto)).await?;
        self.edit_saved(store, |saved| {
            saved.before_calibration = None;
            saved.unconfirmed = None;
        })
        .await;
        Ok(())
    }

    /// Gives a link that replaced another one during a calibration the exposure that the
    /// calibration shows. The tracker can have restarted in between.
    pub(super) async fn keep_calibration_exposure(
        &self,
        device: &VmDevice,
        preset: ScreenExposurePreset,
    ) {
        if self.supported
            && device.control_ready()
            && let Err(error) = apply(device, preset).await
        {
            tracing::warn!(%error, "Could not keep the calibration's exposure");
        }
    }

    pub(super) fn before_calibration(&self) -> Option<ScreenExposurePreset> {
        self.saved()?.before_calibration
    }

    /// Remembers the tracker's own exposure and gain before a group's replace them.
    async fn keep_own_exposure(&mut self, device: &VmDevice, store: &ScreenGroupStore) {
        match read_configured(device, self.before_calibration()).await {
            Ok(reported) => {
                self.edit_saved(store, |saved| saved.note_own(reported))
                    .await;
            }
            Err(error) => {
                tracing::warn!(%error, "Could not read the tracker's own exposure");
            }
        }
    }

    /// Sends an exposure and gain. What the tracker may have is saved before, because its answer
    /// can get lost. What it had before a calibration is saved already, and may be its own.
    async fn send(
        &mut self,
        device: &VmDevice,
        store: &ScreenGroupStore,
        preset: ScreenExposurePreset,
    ) -> Result<(), ExposureError> {
        let request = exposure_request(preset)?;
        if !self.supported || self.before_calibration() == Some(preset) {
            return send_exposure(device, request).await;
        }
        let earlier = self.saved().and_then(|saved| saved.unconfirmed);
        self.edit_saved(store, |saved| saved.unconfirmed = Some(preset))
            .await;
        let result = send_exposure(device, request).await;
        match result {
            Ok(()) => self.note(store, |saved| saved.unconfirmed = None),
            Err(ExposureError::Unconfirmed) => false,
            // It refused this one, so it still has what it had.
            Err(_) => self.note(store, |saved| saved.unconfirmed = earlier),
        };
        result
    }

    /// Changes what is remembered about the tracker, without saving it yet. Returns whether that
    /// changed anything.
    ///
    /// Someone may have moved the tracker since the last [`Self::refresh`], so `edit` gets what is
    /// there now. It must leave the tracker's group and screens alone.
    fn note(&mut self, store: &ScreenGroupStore, edit: impl FnOnce(&mut TrackerGroups)) -> bool {
        let changed = store.edit_tracker(self.uuid, edit);
        self.saved = store.current().tracker(self.uuid).cloned();
        changed
    }

    async fn edit_saved(
        &mut self,
        store: &ScreenGroupStore,
        edit: impl FnOnce(&mut TrackerGroups),
    ) {
        if self.note(store, edit)
            && let Err(error) = store.save().await
        {
            tracing::warn!(%error, "Could not save what the tracker uses");
        }
    }

    /// The tracker's own exposure and the group's that replaces it right now.
    pub(super) fn replaced_exposure(&self) -> Option<(ScreenExposurePreset, ScreenExposurePreset)> {
        let GivenExposure::Group(group) = self.exposure else {
            return None;
        };
        Some((self.saved()?.own?, group))
    }

    /// The exposure and gain of the group in use. `None` leaves the tracker on its own, because the
    /// group has none or the firmware can't take them.
    fn active_preset(&self) -> Option<ScreenExposurePreset> {
        self.active()?.exposure.filter(|_| self.supported)
    }

    /// The screens to follow: the group's, or none when no group has a screen. Also none while
    /// the group's exposure and gain could not be set, because the tracker would then misread the
    /// markers.
    fn scope(&self) -> ScreenScope {
        let Some(group) = self.active() else {
            return ScreenScope::Inactive;
        };
        if self.mode == ExposureMode::Group && matches!(self.exposure, GivenExposure::Failed(_)) {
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
            active_power: active.map(|group| wire::MarkerPower::from(group.marker_power).into()),
            active_group: active.map(|group| group.id),
            exposure_mode: wire::ExposureMode::from(self.mode).into(),
            groups: self.groups.iter().map(wire_group).collect(),
            presets_supported: self.supported,
            detected_screens: Vec::new(),
            apply_error: match &self.exposure {
                GivenExposure::Failed(failed) => Some(failed.error.to_string()),
                GivenExposure::Own | GivenExposure::Group(_) => None,
            },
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
    pub(super) fn refresh(&mut self, shared: Arc<SharedGroups>, screens: Arc<Calibrations>) {
        let calibrated = !Arc::ptr_eq(&self.screens, &screens);
        if !calibrated && Arc::ptr_eq(&self.shared, &shared) {
            return;
        }
        let before = self.active().map(|group| group.id);
        self.saved = shared.tracker(self.uuid).cloned();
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
        self.exposure = GivenExposure::Own;
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    /// The tracker doesn't have the exposure it should have, or may not.
    fn failed(&mut self, error: ExposureError) {
        self.exposure = GivenExposure::Failed(Failed {
            error,
            wanted: self.active_preset(),
            retry_at: (!error.is_final()).then(|| Instant::now() + EXPOSURE_RETRY_DELAY),
        });
    }

    /// Whether sending the exposure again has to wait. Every marker report asks, and most would
    /// otherwise stop the reports for another try.
    fn waits_to_retry(&self) -> bool {
        matches!(&self.exposure, GivenExposure::Failed(failed)
            if failed.wanted == self.active_preset()
                && failed.retry_at.is_none_or(|at| Instant::now() < at))
    }

    /// The tracker may take what it refused before, now that its settings changed.
    pub(super) fn settings_changed(&mut self) {
        if let GivenExposure::Failed(failed) = &mut self.exposure {
            failed.retry_at = Some(Instant::now());
        }
    }

    pub(super) fn has_fixed_exposure(&self) -> bool {
        matches!(self.exposure, GivenExposure::Group(_))
    }

    pub(super) fn verify(&self, tracker: &DeviceTracker) {
        let Some(screen_id) = tracker.checked_screen() else {
            return;
        };
        if !self.has_fixed_exposure()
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

    /// Gives the tracker the exposure it should have, unless it has it: its group's, or its own
    /// when the group has none or the tracker doesn't use the group's.
    async fn apply_group_exposure(&mut self) -> Result<(), String> {
        let groups = &self.screen_groups;
        if !groups.supported {
            return Ok(());
        }
        let wanted = groups.active_preset();
        let group = groups.mode == ExposureMode::Group;
        let in_line = match groups.exposure {
            GivenExposure::Own => !group || wanted.is_none(),
            GivenExposure::Group(preset) => wanted == Some(preset),
            GivenExposure::Failed(_) => false,
        };
        if in_line && !self.has_leftover_exposure() {
            return Ok(());
        }
        self.exposure_in_use()?;
        let links = self.packet_links();
        let store = self.context.screen_groups.clone();
        if !group {
            let Some(link) = links.first() else {
                return Ok(());
            };
            self.pause_sensor_streams(&links, "exposure change").await;
            let result = self.screen_groups.settle_own(link, &store).await;
            if let Err(error) = result {
                self.exposure_failed(error);
                return Err(error.into());
            }
            self.screen_groups.exposure = GivenExposure::Own;
            self.screen_groups.publish();
            return Ok(());
        }
        if !self.screen_groups.has_fixed_exposure() {
            if let Some(link) = links.first() {
                self.screen_groups.keep_own_exposure(link, &store).await;
            } else if wanted.is_some() {
                return Err("Reconnect the tracker before you move it to another screen.".into());
            }
        }
        let target = match wanted {
            Some(preset) => Some(preset),
            // The group's stays in the tracker until its own is back, also after a failed try.
            None => self
                .screen_groups
                .saved()
                .and_then(|saved| saved.own.filter(|_| saved.is_replaced())),
        };
        if let Some(target) = target
            && let Err(error) = self.write_exposure(target).await
        {
            self.exposure_failed(error);
            return Err(error.into());
        }
        self.screen_groups.note(&store, |saved| {
            saved.note_replaced_by(wanted);
        });
        self.screen_groups.exposure = wanted.map_or(GivenExposure::Own, GivenExposure::Group);
        // Streams restarted with another exposure see the markers anew.
        self.tracker.select_screen_scope(self.screen_groups.scope());
        self.screen_groups.publish();
        save(&store).await
    }

    /// Whether the tracker can have the exposure of a group it is no longer in, a calibration's, or
    /// one that it never confirmed.
    fn has_leftover_exposure(&self) -> bool {
        let groups = &self.screen_groups;
        self.held_exposure.is_none()
            && !self.packet_links().is_empty()
            && groups.saved().is_some_and(|saved| {
                if groups.mode == ExposureMode::Group {
                    saved.before_calibration.is_some()
                        || (saved.is_replaced() && groups.active_preset().is_none())
                } else {
                    saved.before_calibration.is_some() || saved.unconfirmed.is_some()
                }
            })
    }

    /// Tries again later, and follows no screens meanwhile if the group's exposure is missing.
    pub(super) fn exposure_failed(&mut self, error: ExposureError) {
        if self.screen_groups.supported {
            self.screen_groups.failed(error);
            self.tracker.select_screen_scope(self.screen_groups.scope());
            self.screen_groups.publish();
        }
    }

    /// Gives the link that reports now come over the exposure that the tracker should have.
    pub(super) async fn restore_exposure(&mut self, link: &VmDevice) {
        if let Some(held) = &mut self.held_exposure {
            if let Some(preset) = held.reconnected() {
                self.screen_groups
                    .keep_calibration_exposure(link, preset)
                    .await;
            }
            return;
        }
        self.screen_groups
            .restore(Some(link), &mut self.tracker, &self.context.screen_groups)
            .await;
    }

    /// Remembers what a calibration replaced in case the tracker disconnects before it is put
    /// back. `None` once it is.
    pub(super) async fn remember_before_calibration(
        &mut self,
        before: Option<ScreenExposurePreset>,
    ) {
        if self.screen_groups.supported {
            // A save that fails is logged. The calibration works all the same.
            self.screen_groups
                .edit_saved(&self.context.screen_groups, |saved| {
                    saved.before_calibration = before;
                })
                .await;
        }
    }

    /// Why the exposure can't change right now, if so.
    fn exposure_in_use(&self) -> Result<(), String> {
        if self.held_exposure.is_some() {
            return Err("A calibration controls this tracker's exposure right now.".into());
        }
        if self.is_in_image_mode() {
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
        let store = self.context.screen_groups.clone();
        let own = self.screen_groups.saved().and_then(|saved| saved.own);
        let leaves_group = self.screen_groups.has_fixed_exposure();
        if mode != ExposureMode::Group
            && (leaves_group || mode == ExposureMode::Fixed)
            && let Some(own) = own
        {
            // Setting it also turns off auto exposure, so the tracker is on its own values even
            // when turning auto exposure on fails below.
            self.write_own_exposure(own).await?;
            self.screen_groups.note(&store, |saved| {
                saved.note_replaced_by(None);
                saved.exposure = ExposureMode::Fixed;
            });
            self.screen_groups
                .leave_group_exposure(ExposureMode::Fixed, &mut self.tracker);
        }
        if mode != ExposureMode::Group || self.screen_groups.active_preset().is_none() {
            self.set_firmware_auto_exposure(mode == ExposureMode::Auto)
                .await?;
        }
        self.screen_groups
            .note(&store, |saved| saved.exposure = mode);
        self.screen_groups
            .leave_group_exposure(mode, &mut self.tracker);
        let followed = if mode == ExposureMode::Group {
            self.follow_screen_group().await
        } else {
            Ok(())
        };
        save(&store).await?;
        followed
    }

    /// Gives the tracker an exposure and gain of its own, whatever its group uses.
    pub(super) async fn set_own_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), String> {
        self.exposure_in_use()?;
        self.refresh_screen_groups();
        self.write_own_exposure(preset).await?;
        self.screen_groups
            .note(&self.context.screen_groups, |saved| {
                saved.own = Some(preset);
                saved.note_replaced_by(None);
                saved.exposure = ExposureMode::Fixed;
            });
        self.screen_groups
            .leave_group_exposure(ExposureMode::Fixed, &mut self.tracker);
        save(&self.context.screen_groups).await
    }

    pub(super) async fn write_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), ExposureError> {
        exposure_request(preset)?;
        let links = self.packet_or_control_links();
        let link = links.first().ok_or(ExposureError::NoLink)?;
        self.pause_sensor_streams(&links, "exposure change").await;
        self.screen_groups
            .send(link, &self.context.screen_groups, preset)
            .await
    }

    /// Replaces the exposure in use with one of the tracker's own.
    async fn write_own_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), ExposureError> {
        let result = self.write_exposure(preset).await;
        // Nobody knows what the tracker has now, so it gets what it had until now again.
        if result == Err(ExposureError::Unconfirmed) {
            self.exposure_failed(ExposureError::Unconfirmed);
        }
        result
    }

    /// Changes the exposure and gain kept for the tracker. While a group's are in use, it takes
    /// effect when the tracker leaves them.
    pub(super) async fn edit_own_exposure(
        &mut self,
        edit: impl FnOnce(&mut ScreenExposurePreset),
    ) -> Result<(), String> {
        let changed = self
            .screen_groups
            .note(&self.context.screen_groups, |saved| {
                if let Some(own) = &mut saved.own {
                    edit(own);
                }
            });
        if changed {
            save(&self.context.screen_groups).await?;
        }
        Ok(())
    }

    /// Runs before the tracker saves its settings. It saves the exposure it is using, so a group's
    /// has to make way for its own first. Returns what to put back.
    pub(super) async fn own_exposure_for_saving(
        &mut self,
    ) -> Result<Option<ScreenExposurePreset>, String> {
        let Some((own, group)) = self.screen_groups.replaced_exposure() else {
            return Ok(None);
        };
        self.write_own_exposure(own).await?;
        Ok(Some(group))
    }

    pub(super) async fn restore_group_exposure(&mut self, group: ScreenExposurePreset) {
        if let Err(error) = self.write_exposure(group).await {
            tracing::warn!(%error, "Could not put the screen group's exposure back");
            self.exposure_failed(error);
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

/// The request that gives a tracker this exposure and gain. A preset can hold ones that no tracker
/// takes, because a tracker reported them or an older version saved them.
pub(super) fn exposure_request(preset: ScreenExposurePreset) -> Result<Request, ExposureError> {
    let exposure =
        Exposure::from_exact_micros(preset.exposure_us).ok_or(ExposureError::OutOfRange)?;
    let gain = Gain::new(preset.gain).ok_or(ExposureError::OutOfRange)?;
    Ok(Request::SetTrackingExposure(TrackingExposure {
        exposure: exposure.steps(),
        gain: gain.get(),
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
    call_with_timeout(
        CALL_TIMEOUT,
        "Reading tracker exposure",
        read_configured_exposure(device),
    )
    .await
}

/// Reads the exposure and gain in the tracker's settings. Streams can go on: the tracker answers
/// this bank from memory, without waiting for the sensor.
pub(super) async fn read_configured_exposure(
    device: &VmDevice,
) -> odyssey_usb::Result<ScreenExposurePreset> {
    let exposure = device
        .read_register(Port::Wf, CONFIGURED_BANK, EXPOSURE_REGISTER)
        .await?;
    let gain = device
        .read_register(Port::Wf, CONFIGURED_BANK, GAIN_REGISTER)
        .await?;
    Ok(ScreenExposurePreset {
        exposure_us: Exposure::from_register(exposure).micros(),
        gain,
    })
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
