//! Lets a manual calibration tune the tracker's exposure and gain, then puts back what the
//! tracker had.

use odyssey_hub_common::config::ScreenExposurePreset;
use odyssey_protocol::Port;
use odyssey_protocol::pag7665::{CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure, GAIN_REGISTER};
use odyssey_protocol::v1::{Request, Response};
use odyssey_usb::device::VmDevice;

use super::screen_groups::{ExposureError, exposure_request, send_exposure};
use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};

/// What the tracker had before a calibration took over its exposure.
#[derive(Clone, Copy, Debug)]
pub(super) struct HeldExposure {
    before: ScreenExposurePreset,
    /// What the calibration shows.
    current: ScreenExposurePreset,
    /// Whether the experimental auto exposure was running. Fixing the exposure turns it off.
    auto: bool,
    /// Whether the calibration wrote anything, so there is something to restore.
    changed: bool,
    /// Whether reports come over another link now. The tracker can have restarted in between, and
    /// nothing gave it the exposure it should have after the calibration.
    reconnected: bool,
}

impl HeldExposure {
    /// Takes in that another link is in use. Returns the exposure to keep on it, `None` while auto
    /// exposure chooses it.
    pub(super) fn reconnected(&mut self) -> Option<ScreenExposurePreset> {
        self.reconnected = true;
        (self.changed || !self.auto).then_some(self.current)
    }
}

impl DeviceHandler {
    pub(super) async fn hold_calibration_exposure(
        &mut self,
    ) -> Result<ScreenExposurePreset, String> {
        if self.held_exposure.is_some() {
            return Err("A calibration already controls this tracker's exposure.".into());
        }
        if self.image_session.is_some() || self.image_reboot_required {
            return Err("Close the camera preview and restore tracking first.".into());
        }
        let links = self.packet_links();
        let link = links
            .first()
            .ok_or("Reconnect the tracker before calibrating.")?;
        let held = call_with_timeout(CALL_TIMEOUT, "Reading tracker exposure", async {
            let exposure = link
                .read_register(Port::Wf, CONFIGURED_BANK, EXPOSURE_REGISTER)
                .await?;
            let gain = link
                .read_register(Port::Wf, CONFIGURED_BANK, GAIN_REGISTER)
                .await?;
            // A tracker without auto exposure refuses the question, which means it is off.
            let auto = matches!(
                link.request(Request::GetAutoExposure).await,
                Ok(Response::AutoExposure(true))
            );
            let current = ScreenExposurePreset {
                exposure_us: Exposure::from_register(exposure).micros(),
                gain,
            };
            Ok::<_, odyssey_usb::Error>(HeldExposure {
                before: current,
                current,
                auto,
                changed: false,
                reconnected: false,
            })
        })
        .await?;
        // The last calibration may not have got the tracker's exposure back.
        let before = self.screen_groups.before_calibration();
        self.held_exposure = Some(HeldExposure {
            before: before.unwrap_or(held.before),
            ..held
        });
        Ok(held.current)
    }

    pub(super) async fn set_held_exposure(
        &mut self,
        preset: ScreenExposurePreset,
    ) -> Result<(), String> {
        if self.held_exposure.is_none() {
            return Err("Start the calibration before changing the exposure.".into());
        }
        let request = exposure_request(preset)?;
        let links = self.packet_links();
        let link = links
            .first()
            .ok_or("Reconnect the tracker before calibrating.")?;
        self.pause_sensor_streams(&links, "calibration exposure")
            .await;
        let result = send_exposure(link, request).await;
        self.stream_timers.arm_resume();
        // A failed write may still have reached the tracker, so only an unchanged one skips
        // the restore.
        if let Some(held) = &mut self.held_exposure
            && matches!(result, Ok(()) | Err(ExposureError::Unconfirmed))
        {
            held.changed = true;
            held.current = preset;
            let before = held.before;
            self.remember_before_calibration(Some(before)).await;
        }
        Ok(result?)
    }

    pub(super) async fn release_calibration_exposure(&mut self) {
        let Some(held) = self.held_exposure.take() else {
            return;
        };
        let links = self.packet_links();
        let Some(link) = links.first() else {
            // What to put back is saved for the next connection.
            return;
        };
        if held.reconnected {
            self.pause_sensor_streams(&links, "calibration exposure")
                .await;
            self.restore_exposure(link).await;
            self.stream_timers.arm_resume();
        } else if held.changed {
            match self.put_back(link, held).await {
                Ok(()) => self.remember_before_calibration(None).await,
                Err(error) => {
                    tracing::warn!(%error, "Could not restore the tracker's exposure yet");
                    self.exposure_failed(error);
                }
            }
        }
    }

    async fn put_back(&mut self, link: &VmDevice, held: HeldExposure) -> Result<(), ExposureError> {
        self.write_exposure(held.before).await?;
        if held.auto {
            send_exposure(link, Request::SetAutoExposure(true)).await?;
        }
        Ok(())
    }
}
