//! What the fields of a request mean, checked before anything is done with them.

use odyssey_common::ScreenId;
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_server_interface::{Device, device_event};

use super::status::RequestError;

const UUID_LEN: usize = 6;

/// A request must identify exactly one six-byte UUID. Padding or truncating could
/// address a different connected unit.
pub(super) fn uuid_from_bytes(bytes: &[u8]) -> Result<[u8; UUID_LEN], RequestError> {
    bytes
        .try_into()
        .map_err(|_conversion_error| RequestError::Invalid("device.uuid length (expected 6 bytes)"))
}

/// The uuid of the device a request names. An unset `device` is the caller's error.
pub(super) fn requested_uuid(device: Option<Device>) -> Result<[u8; UUID_LEN], RequestError> {
    let device = device.ok_or(RequestError::Missing("device"))?;
    uuid_from_bytes(&device.uuid)
}

/// The pose and time of a request, if it has one.
pub(super) fn requested_pose(
    event: Option<device_event::TrackingEvent>,
) -> Result<Option<TrackingEvent>, RequestError> {
    event
        .map(TryInto::try_into)
        .transpose()
        .map_err(RequestError::Missing)
}

/// Narrows a request field to a byte. A cut off one could be another register than the caller asked
/// for.
pub(super) fn request_byte(value: u32, field: &'static str) -> Result<u8, RequestError> {
    u8::try_from(value).map_err(|_too_large| RequestError::Invalid(field))
}

/// The screen a request is about, if the hub tracks it.
pub(super) fn requested_screen(id: u32) -> Result<ScreenId, RequestError> {
    let id = ScreenId::try_from(id).ok().filter(|id| id.is_tracked());
    id.ok_or(RequestError::Invalid("screen id"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_uuid_lengths_are_refused_instead_of_aliasing_another_device() {
        assert!(matches!(
            uuid_from_bytes(&[1; 5]),
            Err(RequestError::Invalid(_))
        ));
        assert!(matches!(
            uuid_from_bytes(&[1; 7]),
            Err(RequestError::Invalid(_))
        ));
        assert_eq!(uuid_from_bytes(&[1; 6]).unwrap(), [1; 6]);
    }

    #[test]
    fn unset_device_is_a_missing_field() {
        assert!(matches!(
            requested_uuid(None),
            Err(RequestError::Missing("device"))
        ));
    }
}
