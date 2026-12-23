//! Zeroing: the per-unit rotation that makes the unit point at a chosen screen target.

use nalgebra::{Isometry3, Point2, Translation3, UnitQuaternion};
use odyssey_cv::helpers as ats_helpers;
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;
use odyssey_hub_common::events::{DeviceEventKind, TrackingEvent};
use tracing::{debug, info, warn};

use super::DeviceHandler;
use crate::device_tasks::tracking::{ZeroBasis, calculate_zero_offset_from_tracking_event};

/// A zero that was replaced, with what the tracker knew about how it was taken.
pub(super) struct ReplacedZero {
    offset: Option<Isometry3<f32>>,
    basis: ZeroBasis,
}

impl DeviceHandler {
    pub(super) async fn on_reset_zero(&mut self) {
        debug!("ResetZero requested for {:02x?}", self.device.uuid);
        let saved = Self::saved_offset(self.device.uuid).await;
        self.replace_zero(saved).await;
    }

    pub(super) async fn on_clear_zero(&mut self) {
        debug!(
            "ClearZero - removing stored device offset for {:02x?}",
            self.device.uuid
        );
        self.replace_zero(None).await;
    }

    /// Puts `offset` in place of the zero in use, which [`Self::on_undo_zero_change`] can bring
    /// back.
    async fn replace_zero(&mut self, offset: Option<Isometry3<f32>>) {
        let replaced = self.set_offset(offset).await;
        self.replaced_zero = Some(ReplacedZero {
            offset: replaced,
            basis: self.tracker.take_zero(),
        });
        self.context
            .emit_device_event(&self.device, DeviceEventKind::ZeroResult(true));
    }

    pub(super) async fn on_undo_zero_change(&mut self) {
        let replaced = self.replaced_zero.take();
        let done = replaced.is_some();
        if let Some(ReplacedZero { offset, basis }) = replaced {
            self.set_offset(offset).await;
            self.tracker.put_back_zero(basis);
        }
        self.context
            .emit_device_event(&self.device, DeviceEventKind::ZeroResult(done));
    }

    /// Returns the offset that was in use.
    async fn set_offset(&mut self, offset: Option<Isometry3<f32>>) -> Option<Isometry3<f32>> {
        let mut offsets = self.context.device_offsets.lock().await;
        match offset {
            Some(offset) => offsets.insert(self.device.uuid, offset),
            None => offsets.remove(&self.device.uuid),
        }
    }

    pub(super) async fn on_save_aim_calibration(
        &mut self,
        screen_id: u8,
        screen: Box<odyssey_common::ScreenCalibration<f32>>,
        zero: Option<Isometry3<f32>>,
    ) -> Result<(), String> {
        #[cfg(feature = "sim")]
        if !crate::sim::persists(self.device.uuid) {
            return Err("Use --temp-config to calibrate a simulated tracker.".into());
        }

        let _write_guard = crate::screen_watch::CALIBRATION_WRITE_LOCK.lock().await;
        let mut offsets = self.context.device_offsets.lock().await;
        let mut calibrations = (**self.context.screen_calibrations.load()).clone();
        let previous = calibrations
            .iter()
            .find(|(id, _)| *id == screen_id)
            .map(|(_, replaced)| replaced.clone());
        if let (Some(previous), Some(dir)) = (previous, self.context.screens_dir.clone()) {
            let at_unix_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis() as u64);
            let correction = odyssey_autocalib::session::Correction {
                screen_id,
                at_unix_ms,
                moved: Vec::new(),
                previous,
            };
            tokio::task::spawn_blocking(move || {
                odyssey_autocalib::session::save_history(&dir, &correction)
            })
            .await
            .map_err(|error| format!("Could not keep the earlier calibration: {error}"))?
            .map_err(|error| format!("Could not keep the earlier calibration: {error}"))?;
        }
        if let Some((_, active)) = calibrations.iter_mut().find(|(id, _)| *id == screen_id) {
            active.clone_from(&screen);
        } else {
            calibrations
                .try_push((screen_id, (*screen).clone()))
                .map_err(|_full| "screen calibration list is full".to_owned())?;
            calibrations.sort_unstable_by_key(|(id, _)| *id);
        }
        odyssey_hub_common::config::aim_calibration_save_async(
            self.device.uuid,
            zero,
            screen_id,
            &screen,
        )
        .await
        .map_err(|error| format!("Could not save the calibration: {error:?}"))?;
        self.context
            .screen_calibrations
            .store(std::sync::Arc::new(calibrations));

        if let Some(zero) = zero {
            offsets.insert(self.device.uuid, zero);
            self.replaced_zero = None;
        }
        self.tracker.reset_after_calibration();
        Ok(())
    }

    /// The live sight origin; `None` while it is the assumed default.
    pub(super) async fn on_get_sight_offset(&mut self) -> Option<[f32; 2]> {
        let offsets = self.context.device_offsets.lock().await;
        let origin = offsets.get(&self.device.uuid)?.translation.vector;
        (origin != DEFAULT_SIGHT_ORIGIN).then_some([origin.x, origin.y])
    }

    pub(super) async fn on_save_zero(&mut self) {
        debug!("SaveZero requested for {:02x?}", self.device.uuid);
        // Keep the guard through the write: concurrent saves must not persist an
        // older snapshot after a newer one.
        let offsets = self.context.device_offsets.lock().await;
        #[cfg(feature = "sim")]
        let offsets = persisted(&offsets);
        let result = odyssey_hub_common::config::device_offsets_save_async(&offsets).await;
        if let Err(error) = &result {
            warn!("Failed to save zero offsets: {error}");
        }
        self.context.emit_device_event(
            &self.device,
            DeviceEventKind::SaveZeroResult(result.is_ok()),
        );
    }

    pub(super) async fn on_zero(
        &mut self,
        translation: Option<Translation3<f32>>,
        target: Point2<f32>,
        tracking_event: Option<TrackingEvent>,
    ) {
        let uuid = self.device.uuid;
        let translation = match translation {
            Some(translation) => translation,
            None => self
                .context
                .device_offsets
                .lock()
                .await
                .get(&uuid)
                .map_or_else(
                    || Translation3::from(DEFAULT_SIGHT_ORIGIN),
                    |offset| offset.translation,
                ),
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
            self.context
                .emit_device_event(&self.device, DeviceEventKind::ZeroResult(false));
            return;
        };
        let offset = Isometry3::from_parts(translation, rotation);
        info!("Zero offset computed for {uuid:02x?}: {offset:?}");
        self.context
            .device_offsets
            .lock()
            .await
            .insert(uuid, offset);
        self.tracker.record_zero(translation, target);
        self.replaced_zero = None;
        self.context
            .emit_device_event(&self.device, DeviceEventKind::ZeroResult(true));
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
                &screen_calibrations,
                &self.tracker.foveated,
            ),
        }
    }

    /// The offset last written to the configuration for this unit.
    async fn saved_offset(uuid: [u8; 6]) -> Option<Isometry3<f32>> {
        #[cfg(feature = "sim")]
        if !crate::sim::persists(uuid) {
            return None;
        }
        odyssey_hub_common::config::device_offsets_async()
            .await
            .into_value()
            .get(&uuid)
            .copied()
    }
}

/// The offsets that belong in the configuration file.
#[cfg(feature = "sim")]
fn persisted(
    offsets: &std::collections::HashMap<[u8; 6], Isometry3<f32>>,
) -> std::borrow::Cow<'_, std::collections::HashMap<[u8; 6], Isometry3<f32>>> {
    if offsets.keys().all(|uuid| crate::sim::persists(*uuid)) {
        return std::borrow::Cow::Borrowed(offsets);
    }
    std::borrow::Cow::Owned(
        offsets
            .iter()
            .filter(|(uuid, _)| crate::sim::persists(**uuid))
            .map(|(uuid, offset)| (*uuid, *offset))
            .collect(),
    )
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use super::*;

    #[test]
    fn simulated_offsets_are_not_written_to_the_users_configuration() {
        let real = [0xd2, 0xa6, 0x07, 0xd5, 0xdc, 0xea];
        let offsets = std::collections::HashMap::from([
            (real, Isometry3::identity()),
            (odyssey_sim::UNIT_UUID, Isometry3::identity()),
        ]);
        assert_eq!(persisted(&offsets).keys().collect::<Vec<_>>(), [&real]);
    }
}
