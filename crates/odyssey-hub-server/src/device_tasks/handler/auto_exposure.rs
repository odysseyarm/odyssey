//! Reads and changes the tracker's experimental auto exposure on behalf of Desktop.

use odyssey_protocol::v1::{Request, Response};

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};

impl DeviceHandler {
    pub(super) async fn get_auto_exposure(&mut self) -> Result<bool, String> {
        let links = self.packet_links();
        let link = links
            .first()
            .ok_or("Reconnect the tracker before reading auto exposure.")?;
        match call_with_timeout(
            CALL_TIMEOUT,
            "Reading auto exposure",
            link.request(Request::GetAutoExposure),
        )
        .await?
        {
            Response::AutoExposure(enabled) => Ok(enabled),
            other => Err(format!(
                "The tracker answered {other:?} to the auto exposure question."
            )),
        }
    }

    /// Turns auto exposure on or off. Turning it on releases an active screen group, because a
    /// group fixes the exposure.
    pub(super) async fn set_auto_exposure(&mut self, enabled: bool) -> Result<(), String> {
        if self.held_exposure.is_some() {
            return Err("A calibration controls this tracker's exposure right now.".into());
        }
        let links = self.packet_links();
        let link = links
            .first()
            .ok_or("Reconnect the tracker before changing auto exposure.")?;
        match call_with_timeout(
            CALL_TIMEOUT,
            "Changing auto exposure",
            link.request(Request::SetAutoExposure(enabled)),
        )
        .await?
        {
            Response::Ok => {}
            other => {
                return Err(format!(
                    "The tracker answered {other:?} to the auto exposure change."
                ));
            }
        }
        if enabled && self.screen_groups.has_fixed_exposure() {
            self.screen_groups.suspend(&mut self.tracker);
        }
        Ok(())
    }
}
