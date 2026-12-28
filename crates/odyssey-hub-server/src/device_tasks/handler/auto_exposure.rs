//! Reads and changes the tracker's experimental auto exposure on behalf of Desktop.

use odyssey_protocol::v1::{Request, Response};

use super::{CALL_TIMEOUT, DeviceHandler, call_with_timeout};
use crate::device_tasks::messages::TaskError;

impl DeviceHandler {
    pub(super) async fn get_auto_exposure(&mut self) -> Result<bool, TaskError> {
        let links = self.packet_links();
        let link = links.first().ok_or_else(|| {
            TaskError::not_connected("Reconnect the tracker before reading auto exposure.")
        })?;
        match call_with_timeout(
            CALL_TIMEOUT,
            "Reading auto exposure",
            link.request(Request::GetAutoExposure),
        )
        .await?
        {
            Response::AutoExposure(enabled) => Ok(enabled),
            other => {
                Err(format!("The tracker answered {other:?} to the auto exposure question.").into())
            }
        }
    }

    /// Turns the firmware's auto exposure on or off, leaving the exposure mode unchanged.
    pub(super) async fn set_firmware_auto_exposure(
        &mut self,
        enabled: bool,
    ) -> Result<(), TaskError> {
        let links = self.packet_links();
        let link = links.first().ok_or_else(|| {
            TaskError::not_connected("Reconnect the tracker before changing auto exposure.")
        })?;
        match call_with_timeout(
            CALL_TIMEOUT,
            "Changing auto exposure",
            link.request(Request::SetAutoExposure(enabled)),
        )
        .await?
        {
            Response::Ok => Ok(()),
            other => {
                Err(format!("The tracker answered {other:?} to the auto exposure change.").into())
            }
        }
    }
}
