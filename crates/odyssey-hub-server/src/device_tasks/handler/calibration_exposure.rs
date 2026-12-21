//! Lets a manual calibration tune the tracker's exposure and gain, then puts back what the
//! tracker had.

use odyssey_hub_common::config::ScreenExposurePreset;
use odyssey_protocol::Port;
use odyssey_protocol::v1::{Request, Response};

use super::screen_groups::{exposure_request, send_exposure};
use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};

/// What the tracker had before a calibration took over its exposure.
#[derive(Clone, Copy, Debug)]
pub(super) struct HeldExposure {
    before: ScreenExposurePreset,
    /// Whether the experimental auto exposure was running. Fixing the exposure turns it off.
    auto: bool,
    /// Whether the calibration wrote anything, so there is something to restore.
    changed: bool,
}

/// Exposure register: bits 6:0 are the time in 100 µs steps, bit 7 is the LED flag.
const EXPOSURE_REGISTER: u8 = 0x67;
const GAIN_REGISTER: u8 = 0x68;
/// Bank 0xff of the Wf port reads back the configured values rather than the live ones.
const CONFIGURED_BANK: u8 = 0xff;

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
            Ok::<_, odyssey_usb::Error>(HeldExposure {
                before: ScreenExposurePreset {
                    exposure_us: u16::from(exposure & 0x7f) * 100,
                    gain,
                },
                auto,
                changed: false,
            })
        })
        .await?;
        self.held_exposure = Some(held);
        Ok(held.before)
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
            && !matches!(result, Err((true, _)))
        {
            held.changed = true;
        }
        result.map_err(|(_, message)| message)
    }

    pub(super) async fn release_calibration_exposure(&mut self) {
        let Some(held) = self.held_exposure.take() else {
            return;
        };
        if !held.changed {
            return;
        }
        let links = self.packet_links();
        let Some(link) = links.first() else {
            return;
        };
        let request = match exposure_request(held.before) {
            Ok(request) => request,
            Err(error) => {
                tracing::warn!(error, "Could not restore the tracker's exposure");
                return;
            }
        };
        self.pause_sensor_streams(&links, "calibration exposure")
            .await;
        if let Err((_, error)) = send_exposure(link, request).await {
            tracing::warn!(error, "Could not restore the tracker's exposure");
        } else if held.auto
            && let Err(error) = link.request(Request::SetAutoExposure(true)).await
        {
            tracing::warn!(%error, "Could not turn auto exposure back on");
        }
        self.stream_timers.arm_resume();
    }
}
