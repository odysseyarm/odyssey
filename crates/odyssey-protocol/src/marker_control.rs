//! GATT protocol for the marker control board. Accessory registration is separate from BLE
//! bonding.

/// UUID bytes in canonical (big-endian) order. Reverse them for BLE advertising data.
///
/// Since: Odyssey Desktop 0.7.4.
pub const SERVICE_UUID: [u8; 16] = 0x9b7a0001_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const DEMAND_UUID: [u8; 16] = 0x9b7a0002_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const MODE_UUID: [u8; 16] = 0x9b7a0003_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Since: Unreleased.
pub const OTA_UUID: [u8; 16] = 0x9b7a0004_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Maximum number of unconfirmed data writes, bounded by the dongle's notification queue.
pub const OTA_WINDOW: usize = 4;
/// Largest OTA write at the default 23-byte ATT MTU, excluding the 3-byte header. A link with a
/// larger negotiated MTU carries frames up to [`max_ota_frame`].
pub const MAX_OTA_WRITE: usize = 20;

/// Returns the largest OTA frame, in bytes, that one write carries at `att_mtu`. The result is
/// at most [`crate::v1::MAX_OTA_FRAME`] and at least [`MAX_OTA_WRITE`].
///
/// Since: Unreleased.
#[must_use]
pub const fn max_ota_frame(att_mtu: u16) -> u16 {
    let payload = att_mtu.saturating_sub(3) as usize;
    let frame = if payload > crate::v1::MAX_OTA_FRAME {
        crate::v1::MAX_OTA_FRAME
    } else if payload < MAX_OTA_WRITE {
        MAX_OTA_WRITE
    } else {
        payload
    };
    frame as u16
}

const _: () = {
    assert!(max_ota_frame(0) == MAX_OTA_WRITE as u16);
    assert!(max_ota_frame(23) == MAX_OTA_WRITE as u16);
    assert!(max_ota_frame(100) == 97);
    assert!(max_ota_frame(247) == crate::v1::MAX_OTA_FRAME as u16);
};

/// Read/write characteristic for the negotiated `v1` `Hello` exchange.
///
/// The host writes a framed `HostMsg::Request` with request id 1 and `Request::Hello`. The board
/// returns a framed `UnitMsg::Response` with the same id and `Response::Hello`.
/// The demand, mode, and OTA characteristics stay unframed.
///
/// Since: Unreleased.
pub const HELLO_UUID: [u8; 16] = 0x9b7a0005_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const LEASE_MILLIS: u64 = 6000;
/// Since: Odyssey Desktop 0.7.4.
pub const RENEW_MILLIS: u64 = 2000;
/// Since: Odyssey Desktop 0.7.4.
pub const ENROLLMENT_SECONDS: u8 = 180;

/// Returns the advisory state of the physical pairing window from the marker's `ServiceData128`.
///
/// Since: Odyssey Desktop 0.7.4.
pub fn parse_pairing_state(data: &[u8]) -> Option<u8> {
    match data {
        [crate::MARKER_PAIRING_STATE_REVISION, seconds] if *seconds <= ENROLLMENT_SECONDS => {
            Some(*seconds)
        }
        _ => None,
    }
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum Mode {
    /// Wire: unversioned BLE Mode characteristic.
    #[default]
    Auto = 0,
    /// Wire: unversioned BLE Mode characteristic.
    Off = 1,
    /// Wire: unversioned BLE Mode characteristic.
    On = 2,
}

/// Since: Odyssey Desktop 0.7.4.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteError {
    Length,
    Value,
}

impl Mode {
    /// Since: Odyssey Desktop 0.7.4.
    ///
    /// # Errors
    ///
    /// Returns an error if `data` is not exactly one recognized mode byte.
    pub fn parse(data: &[u8]) -> Result<Self, WriteError> {
        match data {
            [0] => Ok(Self::Auto),
            [1] => Ok(Self::Off),
            [2] => Ok(Self::On),
            [_] => Err(WriteError::Value),
            _ => Err(WriteError::Length),
        }
    }
}

/// Parses a write to the Demand characteristic, which accepts acknowledged writes only. `[0]`
/// clears the demand and `[1]` renews the lease.
///
/// Since: Odyssey Desktop 0.7.4.
///
/// # Errors
///
/// Returns an error if `data` is not exactly one recognized demand byte.
pub fn parse_demand(data: &[u8]) -> Result<bool, WriteError> {
    match data {
        [0] => Ok(false),
        [1] => Ok(true),
        [_] => Err(WriteError::Value),
        _ => Err(WriteError::Length),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_state_requires_supported_version_exact_length_and_bounded_seconds() {
        for seconds in 0..=ENROLLMENT_SECONDS {
            assert_eq!(
                parse_pairing_state(&[crate::MARKER_PAIRING_STATE_REVISION, seconds]),
                Some(seconds)
            );
        }
        for data in [
            &[][..],
            &[crate::MARKER_PAIRING_STATE_REVISION][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, 1, 0][..],
            &[0, 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION + 1, 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, ENROLLMENT_SECONDS + 1][..],
            &[crate::MARKER_PAIRING_STATE_REVISION, u8::MAX][..],
        ] {
            assert_eq!(parse_pairing_state(data), None);
        }
    }
}
