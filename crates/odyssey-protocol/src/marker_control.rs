//! GATT services and characteristics of the marker control board.
//!
//! UUID constants hold their bytes in canonical (big-endian) order. Reverse them for BLE
//! advertising data. Accessory registration is separate from BLE bonding.
//!
//! Since: Odyssey Desktop 0.7.4.

/// UUID of the marker control service.
///
/// Since: Odyssey Desktop 0.7.4.
pub const SERVICE_UUID: [u8; 16] = 0x9b7a0001_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the Demand characteristic. See [`parse_demand`].
///
/// Since: Odyssey Desktop 0.7.4.
pub const DEMAND_UUID: [u8; 16] = 0x9b7a0002_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the Mode characteristic. See [`Mode`].
///
/// Since: Odyssey Desktop 0.7.4.
pub const MODE_UUID: [u8; 16] = 0x9b7a0003_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// UUID of the OTA characteristic, which carries [`crate::ota`] frames.
///
/// Since: Unreleased.
pub const OTA_UUID: [u8; 16] = 0x9b7a0004_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// Maximum number of OTA data writes that can await confirmation, bounded by the dongle's
/// notification queue.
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

/// UUID of the read/write characteristic for the negotiated `v1` `Hello` exchange.
///
/// The host writes a framed `HostMsg::Request` with request id 1 and `Request::Hello`. The board
/// returns a framed `UnitMsg::Response` with the same id and `Response::Hello`.
/// The demand, mode, and OTA characteristics stay unframed.
///
/// Since: Unreleased.
pub const HELLO_UUID: [u8; 16] = 0x9b7a0005_4f4e_4f44_5953_53455941524du128.to_be_bytes();
/// How long a demand stays active after the last renewal, in milliseconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const LEASE_MILLIS: u64 = 6000;
/// How often the host renews a demand, in milliseconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const RENEW_MILLIS: u64 = 2000;
/// Length of the board's pairing window, in seconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const ENROLLMENT_SECONDS: u8 = 180;

/// Returns the seconds left in the board's pairing window, read from its `ServiceData128`, or
/// `None` if the data is not a pairing state this crate supports.
///
/// The value is advisory.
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

/// Output mode of the board, as written to the Mode characteristic.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum Mode {
    /// The output is on while a host holds the demand lease.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    #[default]
    Auto = 0,
    /// The output stays off.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    Off = 1,
    /// The output stays on.
    ///
    /// Wire: unversioned BLE Mode characteristic.
    On = 2,
}

/// Reason a write to the Demand or Mode characteristic was rejected.
///
/// Since: Odyssey Desktop 0.7.4.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WriteError {
    /// The write is not exactly one byte.
    Length,
    /// The byte is not a recognized value.
    Value,
}

impl Mode {
    /// Parses a write to the Mode characteristic.
    ///
    /// # Errors
    ///
    /// Returns [`WriteError::Length`] if `data` is not exactly one byte, or
    /// [`WriteError::Value`] if the byte is not a recognized mode.
    ///
    /// Since: Odyssey Desktop 0.7.4.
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

/// Parses a write to the Demand characteristic, which accepts acknowledged writes only.
///
/// `[1]` renews the demand lease and `[0]` clears it.
///
/// # Errors
///
/// Returns [`WriteError::Length`] if `data` is not exactly one byte, or [`WriteError::Value`] if
/// the byte is not 0 or 1.
///
/// Since: Odyssey Desktop 0.7.4.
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
