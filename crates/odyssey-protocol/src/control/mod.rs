/// The transport mode as firmware stores it in flash.
///
/// Since: Odyssey Desktop 0.6.0.
pub mod device;

use odyssey_protocol_macros::protocol_type;

/// UUID that identifies a tracker in Bluetooth service data during discovery. Control and data
/// traffic use L2CAP.
pub const TRACKER_SERVICE_UUID: u128 = 0x9b7a1001_4f4e_4f44_5953_53455941524d;

/// How long a host leaves a tracker alone after its Bluetooth link ended or failed to open.
///
/// A tracker that keeps refusing is then not asked in a tight loop, and one that opened a pairing
/// window has time to pair with another host first.
///
/// Since: Unreleased.
pub const TRACKER_RETRY_PAUSE: core::time::Duration = core::time::Duration::from_secs(5);

/// A BLE bond as firmware stores it in flash. The wire counterpart is [`crate::v1::BondRecord`].
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "minicbor", cbor(map))]
#[derive(Clone, Copy, Debug, Default)]
pub struct BondEntry {
    #[cfg_attr(feature = "minicbor", n(0))]
    pub bd_addr: [u8; 6],
    #[cfg_attr(feature = "minicbor", n(1))]
    pub ltk: [u8; 16],
    #[cfg_attr(feature = "minicbor", n(2))]
    pub security_level: u8,
    #[cfg_attr(feature = "minicbor", n(3))]
    pub is_bonded: bool,
    #[cfg_attr(feature = "minicbor", n(4))]
    pub irk: Option<[u8; 16]>,
}

/// Maximum number of BLE bonds a tracker stores. Pairing another host while all of them are in
/// use fails with [`PairingError::BondsFull`](crate::v1::PairingError::BondsFull). Remove a bond
/// first.
///
/// Since: Unreleased.
pub const MAX_BONDS: usize = 4;

/// Returns the BLE address a unit advertises with, derived from its uuid (least significant
/// byte first).
///
/// The top two bits are forced to `11` because the Linux kernel only stores bonds for a static
/// random address. Without this, a unit whose uuid ends in another pattern could not bond with
/// `BlueZ`.
///
/// Since: Unreleased.
#[must_use]
pub const fn ble_address(uuid: [u8; 6]) -> [u8; 6] {
    /// Top two bits of a static random address (Core spec Vol 6 Part B 1.3.2.1).
    const STATIC_RANDOM: u8 = 0xC0;
    let mut address = uuid;
    address[5] |= STATIC_RANDOM;
    address
}

#[cfg(test)]
mod tests {
    use super::ble_address;

    #[test]
    fn ble_address_is_static_random_and_keeps_the_other_bits() {
        let uuid = [0x19, 0xe3, 0x54, 0x3e, 0x7b, 0x6e];
        let address = ble_address(uuid);
        assert_eq!(address[5] & 0xC0, 0xC0);
        assert_eq!(address[..5], uuid[..5]);
        assert_eq!(address[5], 0xEE);
        assert_eq!(ble_address(address), address);
    }
}
