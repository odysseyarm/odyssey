//! The screen group a tracker is in: which screens it follows, and the exposure and gain it needs
//! to see their markers.

use std::sync::Arc;
use std::time::Duration;

use odyssey_hub_common::config::{
    ExposureMode, ScreenExposurePreset, ScreenGroup, ScreenGroupId, ScreenGroups as SharedGroups,
    TrackerGroups,
};
use odyssey_hub_server_interface::tracker_screens_reply::Uses;
use odyssey_hub_server_interface::{self as wire, TrackerScreensReply};
use odyssey_protocol::Port;
use odyssey_protocol::pag7665::{
    CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure, GAIN_REGISTER, Gain,
};
use odyssey_protocol::v1::{Request, Response, TrackingExposure};
use odyssey_tracker_exposure::{
    Answer, Change, ExposureControl, ExposureError, Memory, Question, Step, Time,
};
use odyssey_usb::device::VmDevice;
use tokio::sync::watch;
use tokio::time::Instant;

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::context::Calibrations;
use crate::device_tasks::messages::TaskError;
use crate::device_tasks::tracking::{DeviceTracker, ScreenScope};
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::{ScreenGroupStore, usable_group, wire_group};

pub(super) struct ScreenGroups {
    uuid: [u8; 6],
    shared: Arc<SharedGroups>,
    screens: Arc<Calibrations>,
    /// `shared` as it applies to `screens`.
    groups: Vec<ScreenGroup>,
    /// The group the tracker is in. It can be gone or without a screen.
    group: Option<ScreenGroupId>,
    pub(super) exposure: ExposureControl,
    clock: Clock,
    reply: watch::Sender<TrackerScreensReply>,
}

/// The groups as they apply to `screens`, and the one that a tracker is in. When someone chose its
/// screens, those are one more group.
fn placed(
    uuid: [u8; 6],
    shared: &SharedGroups,
    screens: &Calibrations,
) -> (Vec<ScreenGroup>, Option<ScreenGroupId>) {
    let screens = calibrated_screens(screens);
    let settled = shared.settled(&screens);
    let mut groups = settled.resolved(&screens);
    let chosen = settled.chosen(uuid, &screens);
    let group = chosen.as_ref().map(|chosen| chosen.id);
    groups.extend(chosen);
    (groups, group.or(settled.group_of(uuid)))
}

/// What [`ExposureControl`] takes for the time.
#[derive(Clone, Copy)]
struct Clock(Instant);

impl Clock {
    fn now(self) -> Time {
        Time {
            millis: self.0.elapsed().as_millis() as u64,
        }
    }

    fn instant(self, time: Time) -> Instant {
        self.0 + Duration::from_millis(time.millis)
    }
}

fn memory_of(saved: &TrackerGroups) -> Memory {
    Memory {
        mode: saved.exposure,
        own: saved.own,
        replaced_by: saved.replaced_by,
        unconfirmed: saved.unconfirmed,
    }
}

/// Leaves the tracker's group and screens alone, because someone may be changing them.
const fn save_memory(memory: Memory, saved: &mut TrackerGroups) {
    saved.exposure = memory.mode;
    saved.own = memory.own;
    saved.replaced_by = memory.replaced_by;
    saved.unconfirmed = memory.unconfirmed;
}

impl ScreenGroups {
    pub(super) fn new(
        uuid: [u8; 6],
        shared: Arc<SharedGroups>,
        screens: Arc<Calibrations>,
    ) -> Self {
        let (groups, group) = placed(uuid, &shared, &screens);
        let memory = shared.tracker(uuid).map_or_default(memory_of);
        let mut this = Self {
            uuid,
            groups,
            group,
            shared,
            screens,
            exposure: ExposureControl::new(memory),
            clock: Clock(Instant::now()),
            reply: watch::Sender::new(TrackerScreensReply::default()),
        };
        this.follow_active();
        this
    }

    /// Takes over the exposure of the group that the tracker is in now.
    fn follow_active(&mut self) {
        let preset = self.active().and_then(|group| group.exposure);
        self.exposure.set_group(preset);
    }

    /// The group the tracker is in, or the first with a screen when that one has none left. `None`
    /// when no group has a screen.
    fn active(&self) -> Option<&ScreenGroup> {
        usable_group(&self.groups, self.group)
    }

    /// Gives a tracker that just connected over `link` the exposure it should have.
    pub(super) async fn restore(
        &mut self,
        link: Option<&VmDevice>,
        tracker: &mut DeviceTracker,
        store: &ScreenGroupStore,
    ) {
        // A tracker that was here once stays where it is when others are moved.
        if store.edit_tracker(self.uuid, |_| {}) {
            let _ = save(store).await;
        }
        self.exposure.connected();
        if let Some(link) = link.filter(|link| link.control_ready()) {
            while let Some(step) = self.exposure.next_step(self.clock.now()) {
                match step {
                    Step::Remember(memory) => {
                        // Without a file, it lasts until Odyssey ends.
                        let _ = self.remember(store, memory).await;
                    }
                    Step::Ask(question) => {
                        let answer = ask(link, question).await;
                        self.exposure.answered(self.clock.now(), answer);
                    }
                }
            }
        }
        tracker.select_screen_scope(self.scope());
        self.publish();
    }

    /// The tracker may take an exposure now that it refused before.
    pub(super) fn settings_changed(&mut self) {
        self.exposure.settings_changed(self.clock.now());
    }

    /// Someone may have moved the tracker since the last [`Self::refresh`], so this changes only
    /// what is remembered about its exposure.
    async fn remember(&self, store: &ScreenGroupStore, memory: Memory) -> Result<(), TaskError> {
        if store.edit_tracker(self.uuid, |saved| save_memory(memory, saved)) {
            save(store).await?;
        }
        Ok(())
    }

    /// The screens to follow: the group's, or none when no group has a screen. Also none while
    /// the group's exposure and gain could not be set, because the tracker would then misread the
    /// markers.
    fn scope(&self) -> ScreenScope {
        let Some(group) = self.active() else {
            return ScreenScope::Inactive;
        };
        if self.exposure.mode() == ExposureMode::Group && self.exposure.error().is_some() {
            return ScreenScope::Inactive;
        }
        ScreenScope::Screens(group.screens.iter().copied().collect())
    }

    /// Tells subscribers which screens the tracker uses. They have to be checked again.
    fn publish(&self) {
        self.publish_checked(Vec::new());
    }

    /// Tells subscribers which screens the tracker uses and which it has seen. Sends nothing when
    /// that is what they have, such as after a change to another tracker's group.
    fn publish_checked(&self, detected_screens: Vec<u32>) {
        let active = self
            .active()
            .filter(|_| self.scope() != ScreenScope::Inactive);
        let reply = TrackerScreensReply {
            uses: active.map(|group| {
                if group.is_chosen() {
                    Uses::Chosen(wire_group(group))
                } else {
                    Uses::Group(group.id.into())
                }
            }),
            exposure_mode: wire::ExposureMode::from(self.exposure.mode()).into(),
            presets_supported: self.exposure.is_supported(),
            detected_screens,
            apply_error: self.exposure.error().map(explain),
            chosen_screens: self
                .shared
                .tracker(self.uuid)
                .into_iter()
                .flat_map(|saved| &saved.screens)
                .copied()
                .map(u32::from)
                .collect(),
        };
        self.reply.send_if_modified(|sent| {
            let changed = *sent != reply;
            *sent = reply;
            changed
        });
    }

    /// Takes over changed groups or calibrations.
    pub(super) fn refresh(&mut self, shared: Arc<SharedGroups>, screens: Arc<Calibrations>) {
        let calibrated = !Arc::ptr_eq(&self.screens, &screens);
        if !calibrated && Arc::ptr_eq(&self.shared, &shared) {
            return;
        }
        let before = self.active().map(|group| group.id);
        self.shared = shared;
        self.screens = screens;
        (self.groups, self.group) = placed(self.uuid, &self.shared, &self.screens);
        self.follow_active();
        // A renamed group is still checked. A new calibration or another group isn't.
        let checked = if !calibrated && self.active().map(|group| group.id) == before {
            self.reply.borrow().detected_screens.clone()
        } else {
            Vec::new()
        };
        self.publish_checked(checked);
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<TrackerScreensReply> {
        self.reply.subscribe()
    }

    pub(super) fn verify(&self, tracker: &DeviceTracker) {
        let Some(screen_id) = tracker.checked_screen() else {
            return;
        };
        if !self.exposure.is_on_group()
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
            self.context.screen_calibrations.load(),
        );
    }

    /// Follows changed groups and calibrations. A calibration or the camera preview holds the
    /// exposure, so a change to it waits until they are done.
    pub(super) async fn sync_screen_groups(&mut self) {
        self.refresh_screen_groups();
        if self.can_change_exposure() {
            let _ = self.settle_exposure().await;
        }
        if self.tracker.screen_scope() != self.screen_groups.scope() {
            self.check_screens_again();
        }
    }

    /// When to call [`Self::sync_screen_groups`] if nothing else does before.
    pub(super) fn exposure_retry_at(&self) -> Option<Instant> {
        let screen_groups = &self.screen_groups;
        let retry_at = screen_groups
            .clock
            .instant(screen_groups.exposure.deadline()?);
        self.can_change_exposure().then_some(retry_at)
    }

    fn can_change_exposure(&self) -> bool {
        let link = self.packet_links().into_iter().next();
        self.exposure_in_use().is_ok() && link.is_some_and(|link| link.control_ready())
    }

    /// Brings the tracker in line with its group and says why it couldn't.
    pub(super) async fn follow_screen_group(&mut self) -> Result<(), TaskError> {
        self.refresh_screen_groups();
        let exposure = &mut self.screen_groups.exposure;
        if !exposure.is_supported() && self.packet_or_control_links().is_empty() {
            self.check_screens_again();
            return Ok(());
        }
        if let Err(in_use) = self.exposure_in_use() {
            self.check_screens_again();
            let exposure = &self.screen_groups.exposure;
            return if exposure.is_supported() && !exposure.is_settled() {
                Err(in_use)
            } else {
                Ok(())
            };
        }
        self.screen_groups.exposure.retry();
        self.finish_exposure_change().await
    }

    /// Takes every step that the tracker's exposure needs now. Fails only if what to remember about
    /// it couldn't be saved.
    async fn settle_exposure(&mut self) -> Result<(), TaskError> {
        let store = self.context.screen_groups.clone();
        let mut saved = Ok(());
        let mut changed = false;
        let clock = self.screen_groups.clock;
        while let Some(step) = self.screen_groups.exposure.next_step(clock.now()) {
            changed = true;
            let question = match step {
                Step::Remember(memory) => {
                    saved = self.screen_groups.remember(&store, memory).await;
                    continue;
                }
                Step::Ask(question) => question,
            };
            let links = self.packet_or_control_links();
            if matches!(question, Question::Use(_) | Question::Auto(_)) {
                self.pause_sensor_streams(&links, "exposure change").await;
            }
            let answer = match links.first() {
                Some(link) => ask(link, question).await,
                None => Err(ExposureError::NoLink),
            };
            self.screen_groups.exposure.answered(clock.now(), answer);
        }
        if changed {
            // Streams restarted with another exposure see the markers anew.
            self.check_screens_again();
        }
        saved
    }

    /// Takes the steps for what someone asked for and says how it went.
    async fn finish_exposure_change(&mut self) -> Result<(), TaskError> {
        let saved = self.settle_exposure().await;
        self.check_screens_again();
        self.screen_groups.exposure.result()?;
        saved
    }

    fn check_screens_again(&mut self) {
        self.tracker.select_screen_scope(self.screen_groups.scope());
        self.screen_groups.publish();
    }

    /// Gives the link that reports now come over the exposure that the tracker should have.
    pub(super) async fn restore_exposure(&mut self, link: &VmDevice) {
        self.screen_groups
            .restore(Some(link), &mut self.tracker, &self.context.screen_groups)
            .await;
    }

    /// Why the exposure can't change right now, if so.
    fn exposure_in_use(&self) -> Result<(), TaskError> {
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
    pub(super) async fn set_exposure_mode(&mut self, mode: ExposureMode) -> Result<(), TaskError> {
        self.change_exposure(Change::Mode(mode)).await
    }

    /// Gives the tracker an exposure and gain of its own, whatever its group uses.
    pub(super) async fn set_own_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), TaskError> {
        self.change_exposure(Change::Own(preset)).await
    }

    async fn change_exposure(&mut self, change: Change) -> Result<(), TaskError> {
        self.exposure_in_use()?;
        self.refresh_screen_groups();
        self.screen_groups.exposure.change(change);
        self.finish_exposure_change().await
    }

    /// Changes the exposure and gain kept for the tracker while others are in use.
    pub(super) async fn keep_own_exposure(
        &mut self,
        own: ScreenExposurePreset,
    ) -> Result<(), TaskError> {
        self.screen_groups.exposure.keep_own(own);
        self.settle_exposure().await
    }

    /// Finds out what the tracker has, if only the tracker knows.
    pub(super) async fn learn_exposure(&mut self) -> Result<(), TaskError> {
        if self.screen_groups.exposure.is_known() {
            return Ok(());
        }
        self.exposure_in_use()?;
        self.screen_groups.exposure.retry();
        let _ = self.settle_exposure().await;
        if self.screen_groups.exposure.is_known() {
            Ok(())
        } else {
            Err(ExposureError::Unconfirmed.into())
        }
    }

    /// Someone wrote `own` into the tracker's registers. `confirmed` is false if nobody knows
    /// whether it took it.
    pub(super) async fn wrote_own_exposure(
        &mut self,
        own: ScreenExposurePreset,
        confirmed: bool,
    ) -> Result<(), TaskError> {
        self.screen_groups.exposure.wrote_own(own, confirmed);
        self.settle_exposure().await
    }

    /// Runs before the tracker saves its settings. It saves the exposure it is using, so a group's
    /// has to make way for its own until [`Self::end_saving`].
    pub(super) async fn prepare_saving(&mut self) -> Result<(), TaskError> {
        self.screen_groups.exposure.change(Change::Lend);
        let _ = self.settle_exposure().await;
        Ok(self.screen_groups.exposure.result()?)
    }

    pub(super) async fn end_saving(&mut self) {
        self.screen_groups.exposure.end_change();
        let _ = self.settle_exposure().await;
    }
}

const GROUP_NOT_SAVED: &str =
    "The change is active, but Odyssey couldn't save it for next time. Make it again to retry.";

async fn save(groups: &ScreenGroupStore) -> Result<(), TaskError> {
    groups.save().await.map_err(|error| {
        tracing::warn!(%error, "Could not save the screen groups");
        GROUP_NOT_SAVED.into()
    })
}

/// Why no tracker can use this exposure and gain, if so.
pub(crate) fn check_exposure(preset: ScreenExposurePreset) -> Result<(), TaskError> {
    exposure_request(preset)?;
    Ok(())
}

/// The request that gives a tracker this exposure and gain. A preset can hold ones that no tracker
/// takes, because a tracker reported them or an older version saved them.
fn exposure_request(preset: ScreenExposurePreset) -> Result<Request, ExposureError> {
    let exposure =
        Exposure::from_exact_micros(preset.exposure_us).ok_or(ExposureError::OutOfRange)?;
    let gain = Gain::new(preset.gain).ok_or(ExposureError::OutOfRange)?;
    Ok(Request::SetTrackingExposure(TrackingExposure {
        exposure: exposure.steps(),
        gain: gain.get(),
    }))
}

/// The exposure and gain someone set, from the registers that auto exposure doesn't move.
async fn read_configured(device: &VmDevice) -> Result<ScreenExposurePreset, TaskError> {
    call_with_timeout(
        CALL_TIMEOUT,
        "Reading tracker exposure",
        read_configured_exposure(device),
    )
    .await
}

/// Reads the exposure and gain in the tracker's settings. Streams can go on: the tracker answers
/// this bank from memory, without waiting for the sensor.
async fn read_configured_exposure(device: &VmDevice) -> odyssey_usb::Result<ScreenExposurePreset> {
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

impl From<ExposureError> for TaskError {
    fn from(error: ExposureError) -> Self {
        match error {
            ExposureError::NoLink => Self::not_connected(explain(error)),
            _ => Self::Other(explain(error)),
        }
    }
}

/// What to tell the user.
fn explain(error: ExposureError) -> String {
    match error {
        ExposureError::OutOfRange => {
            let (shortest, longest) = Exposure::MICROS.into_inner();
            let (lowest, highest) = Gain::RANGE.into_inner();
            format!(
                "Use an exposure from {shortest} to {longest} µs in steps of {} µs, and a gain \
                 from {lowest} to {highest}.",
                Exposure::STEP_MICROS
            )
        }
        ExposureError::TooLong => {
            "This exposure is too long for the tracker's frame rate. Shorten it and try again."
                .into()
        }
        ExposureError::Unsupported => {
            "This needs newer tracker firmware. Update the tracker and try again.".into()
        }
        ExposureError::Busy => {
            "The tracker is busy. Close the camera preview and try again.".into()
        }
        ExposureError::Unconfirmed => {
            "The tracker didn't confirm the exposure change. Check the connection and try again."
                .into()
        }
        ExposureError::NoLink => "Reconnect the tracker before changing its exposure.".into(),
    }
}

/// Asks the tracker one question.
async fn ask(link: &VmDevice, question: Question) -> Result<Answer, ExposureError> {
    match question {
        Question::Support => {
            let asked = call_with_timeout(
                CALL_TIMEOUT,
                "Reading tracker features",
                link.supported_endpoints(),
            );
            let key = Request::SetTrackingExposure(TrackingExposure {
                exposure: 1,
                gain: 1,
            })
            .key();
            match asked.await {
                Ok(keys) => Ok(Answer::Supported(
                    keys.is_some_and(|keys| keys.contains(&key)),
                )),
                Err(error) => {
                    tracing::warn!(%error, "Could not discover screen group support");
                    Err(ExposureError::Unconfirmed)
                }
            }
        }
        Question::Settings => match read_configured(link).await {
            Ok(preset) => Ok(Answer::Settings(preset)),
            Err(error) => {
                tracing::warn!(%error, "Could not read the tracker's exposure");
                Err(ExposureError::Unconfirmed)
            }
        },
        Question::Use(preset) => send_exposure(link, exposure_request(preset)?).await,
        Question::Auto(auto) => send_exposure(link, Request::SetAutoExposure(auto)).await,
    }
}

async fn send_exposure(device: &VmDevice, request: Request) -> Result<Answer, ExposureError> {
    use odyssey_protocol::v1::Error;
    let result = tokio::time::timeout(CALL_TIMEOUT, device.request(request)).await;
    let error = match &result {
        Ok(Ok(Response::Ok)) => return Ok(Answer::Done),
        Ok(Err(odyssey_usb::Error::Device(Error::InvalidArgument))) => ExposureError::TooLong,
        Ok(Err(odyssey_usb::Error::Device(Error::Busy))) => ExposureError::Busy,
        Ok(Err(odyssey_usb::Error::Device(Error::Unsupported))) => ExposureError::Unsupported,
        _ => ExposureError::Unconfirmed,
    };
    tracing::warn!(?result, "The tracker didn't change its exposure");
    Err(error)
}

#[cfg(test)]
mod tests {
    use odyssey_common::{MarkerPower, ScreenCalibration, ScreenId};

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
            let screens = ScreenId::all()
                .zip(powers.iter().copied().map(screen))
                .collect();
            ScreenGroups::new([0; 6], Arc::default(), Arc::new(screens)).scope()
        };
        let on =
            |ids: &[u8]| ScreenScope::Screens(ids.iter().copied().map(ScreenId::new).collect());
        assert_eq!(scope(&[]), ScreenScope::Inactive);
        assert_eq!(scope(&[MarkerPower::Low, MarkerPower::High]), on(&[0]));
        // These have the same markers in the same places.
        assert_eq!(scope(&[MarkerPower::Low, MarkerPower::Low]), on(&[0]));
    }
}
