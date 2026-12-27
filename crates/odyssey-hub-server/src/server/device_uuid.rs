use odyssey_hub_server_interface::Device;

use super::rpc_error::RpcError;

const UUID_LEN: usize = 6;

/// A request must identify exactly one six-byte UUID. Padding or truncating could
/// address a different connected unit.
pub(super) fn uuid_from_bytes(bytes: &[u8]) -> Result<[u8; UUID_LEN], RpcError> {
    bytes.try_into().map_err(|_conversion_error| {
        RpcError::InvalidField("device.uuid length (expected 6 bytes)")
    })
}

/// The uuid of the device a request names. An unset `device` is the caller's error.
pub(super) fn requested_uuid(device: Option<Device>) -> Result<[u8; UUID_LEN], RpcError> {
    let device = device.ok_or(RpcError::MissingField("device"))?;
    uuid_from_bytes(&device.uuid)
}

/// The uuids of the trackers a request names, at least one.
pub(super) fn requested_trackers(uuids: &[Vec<u8>]) -> Result<Vec<[u8; UUID_LEN]>, RpcError> {
    if uuids.is_empty() {
        return Err(RpcError::InvalidField("trackers"));
    }
    uuids.iter().map(|uuid| uuid_from_bytes(uuid)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_uuid_lengths_are_refused_instead_of_aliasing_another_device() {
        assert!(matches!(
            uuid_from_bytes(&[1; 5]),
            Err(RpcError::InvalidField(_))
        ));
        assert!(matches!(
            uuid_from_bytes(&[1; 7]),
            Err(RpcError::InvalidField(_))
        ));
        assert_eq!(uuid_from_bytes(&[1; 6]).unwrap(), [1; 6]);
    }

    #[test]
    fn unset_device_is_a_missing_field() {
        assert!(matches!(
            requested_uuid(None),
            Err(RpcError::MissingField("device"))
        ));
    }
}
