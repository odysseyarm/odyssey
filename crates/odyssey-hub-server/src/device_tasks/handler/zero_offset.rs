//! Zeroing: the per-unit rotation that makes the unit point at a chosen screen target.

use std::error::Error;
use std::iter::successors;

use nalgebra::{Isometry3, Point2, Translation3, UnitQuaternion};
use odyssey_cv::helpers as ats_helpers;
use odyssey_hub_common::config::{ConfigError, DEFAULT_SIGHT_ORIGIN, SavedZero};
use odyssey_hub_common::events::{DeviceEventKind, TrackingEvent};
use odyssey_hub_common::zero::ZeroOutcome;
use tracing::{debug, info, warn};

use super::DeviceHandler;
use crate::device_tasks::messages::Reply;
use crate::device_tasks::tracking::{
    ReplacedZero, ZeroAnchor, ZeroBasis, calculate_zero_offset_from_tracking_event,
};
use crate::tracker_settings;

impl DeviceHandler {
    /// Every client gets the event, and `reply` also says why a change failed.
    pub(super) fn finish_zero(
        &self,
        event: fn(bool) -> DeviceEventKind,
        outcome: ZeroOutcome,
        reply: Reply<ZeroOutcome>,
    ) {
        self.context
            .emit_device_event(&self.device, event(outcome == ZeroOutcome::Done));
        let _ = reply.send(Ok(outcome));
    }

    pub(super) async fn on_reset_zero(&mut self) {
        debug!("ResetZero requested for {:02x?}", self.device.uuid);
        let uuid = self.device.uuid;
        let saved = tracker_settings::saved_zero(uuid).await;
        if saved.is_none() {
            let sight_offset = tracker_settings::saved_sight_offset(uuid).await;
            let mut sight_offsets = self.context.sight_offsets.lock().await;
            match sight_offset {
                Some(sight_offset) => sight_offsets.insert(uuid, sight_offset),
                None => sight_offsets.remove(&uuid),
            };
        }
        let (offset, basis) = match saved {
            Some(SavedZero { offset, taken }) => (Some(offset), taken.into()),
            None => (None, ZeroBasis::default()),
        };
        self.replace_zero(offset, basis).await;
    }

    pub(super) async fn on_clear_zero(&mut self) {
        debug!(
            "ClearZero - removing stored device offset for {:02x?}",
            self.device.uuid
        );
        // It belongs to the mount, so the next zero needs it again.
        let sight_offset = self.sight_offset().await;
        self.context
            .sight_offsets
            .lock()
            .await
            .insert(self.device.uuid, sight_offset);
        self.replace_zero(None, ZeroBasis::default()).await;
    }

    /// Where the sight line starts on the tracker, whether it has a zero or not.
    async fn sight_offset(&mut self) -> Translation3<f32> {
        let uuid = &self.device.uuid;
        if let Some(zero) = self.context.device_offsets.lock().await.get(uuid) {
            return zero.translation;
        }
        let sight_offsets = self.context.sight_offsets.lock().await;
        sight_offsets
            .get(uuid)
            .copied()
            .unwrap_or_else(|| DEFAULT_SIGHT_ORIGIN.into())
    }

    /// Puts `offset`, taken as `basis` says, in place of the zero in use, which
    /// [`Self::on_undo_zero_change`] can bring back.
    async fn replace_zero(&mut self, offset: Option<Isometry3<f32>>, basis: ZeroBasis) {
        let replaced = ReplacedZero {
            offset: self.set_offset(offset).await,
            basis: self.tracker.take_zero(),
        };
        self.tracker.put_back_zero(basis);
        self.context
            .replaced_zeros
            .lock()
            .await
            .insert(self.device.uuid, replaced);
    }

    pub(super) async fn on_undo_zero_change(&mut self) -> ZeroOutcome {
        let replaced = self.context.take_replaced_zero(self.device.uuid).await;
        let Some(ReplacedZero { offset, basis }) = replaced else {
            return ZeroOutcome::NothingToPutBack;
        };
        self.set_offset(offset).await;
        self.tracker.put_back_zero(basis);
        ZeroOutcome::Done
    }

    /// Returns the offset that was in use.
    async fn set_offset(&mut self, offset: Option<Isometry3<f32>>) -> Option<Isometry3<f32>> {
        let mut offsets = self.context.device_offsets.lock().await;
        match offset {
            Some(offset) => offsets.insert(self.device.uuid, offset),
            None => offsets.remove(&self.device.uuid),
        }
    }

    /// The live sight origin; `None` while it is the assumed default.
    pub(super) async fn on_get_sight_offset(&mut self) -> Option<[f32; 2]> {
        let origin = self.sight_offset().await.vector;
        (origin != DEFAULT_SIGHT_ORIGIN).then_some([origin.x, origin.y])
    }

    pub(super) async fn on_save_zero(&mut self) -> ZeroOutcome {
        debug!("SaveZero requested for {:02x?}", self.device.uuid);
        // Only this tracker's: the others may have a zero that nobody saved.
        let zero = self
            .context
            .device_offsets
            .lock()
            .await
            .get(&self.device.uuid)
            .map(|offset| self.tracker.zero_to_save(*offset));
        match self.save_zero(zero).await {
            Ok(()) => ZeroOutcome::Done,
            Err(error) => {
                let causes = successors(Some(&error as &dyn Error), |&cause| cause.source());
                let problem = causes
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(": ");
                warn!(
                    "Failed to save the zero of {:02x?}: {problem}",
                    self.device.uuid
                );
                ZeroOutcome::NotSaved(problem)
            }
        }
    }

    async fn save_zero(&mut self, zero: Option<SavedZero<ZeroAnchor>>) -> Result<(), ConfigError> {
        let uuid = self.device.uuid;
        if zero.is_none() {
            let sight_offset = self.context.sight_offsets.lock().await.get(&uuid).copied();
            tracker_settings::save_sight_offset(uuid, sight_offset).await?;
        }
        tracker_settings::save_zero(uuid, zero).await
    }

    pub(super) async fn on_zero(
        &mut self,
        translation: Option<Translation3<f32>>,
        target: Point2<f32>,
        tracking_event: Option<TrackingEvent>,
    ) -> ZeroOutcome {
        let uuid = self.device.uuid;
        let translation = match translation {
            Some(translation) => translation,
            None => self.sight_offset().await,
        };
        info!(
            "Zero received for {uuid:02x?}, translation: {:?}, target: {:?}, has_tracking_event: {}",
            translation.vector,
            target,
            tracking_event.is_some()
        );
        let Some(rotation) = self.zero_rotation(translation, target, tracking_event.as_ref())
        else {
            warn!("Zero offset computation failed for {uuid:02x?} (no valid pose)");
            return ZeroOutcome::NoAim;
        };
        let offset = Isometry3::from_parts(translation, rotation);
        info!("Zero offset computed for {uuid:02x?}: {offset:?}");
        self.context
            .device_offsets
            .lock()
            .await
            .insert(uuid, offset);
        self.tracker
            .record_zero(translation, target, tracking_event.as_ref());
        self.context.take_replaced_zero(uuid).await;
        ZeroOutcome::Done
    }

    /// The client may supply the tracking event it was looking at when the user zeroed.
    /// Otherwise the pose comes from this unit's own tracker state.
    fn zero_rotation(
        &mut self,
        translation: Translation3<f32>,
        target: Point2<f32>,
        tracking_event: Option<&TrackingEvent>,
    ) -> Option<UnitQuaternion<f32>> {
        let screen_calibrations = self.context.screen_calibrations.load();
        match tracking_event {
            Some(tracking_event) => calculate_zero_offset_from_tracking_event(
                translation,
                target,
                &screen_calibrations,
                tracking_event,
            ),
            None => ats_helpers::calculate_zero_offset_quat(
                translation,
                target,
                screen_calibrations.for_cv(),
                self.tracker.timeline.now(),
            ),
        }
    }
}
