/// Since: Odyssey Desktop 0.6.0.
pub mod device;

use odyssey_protocol_macros::protocol_type;

/// A BLE bond as firmware keeps it on flash. The wire counterpart is [`crate::v1::BondRecord`].
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "minicbor", cbor(map))]
#[derive(Clone, Copy, Debug, Default)]
pub struct BondEntry {
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(0))]
    pub bd_addr: [u8; 6],
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(1))]
    pub ltk: [u8; 16],
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(2))]
    pub security_level: u8,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(3))]
    pub is_bonded: bool,
    /// Since: Odyssey Desktop 0.6.0.
    #[cfg_attr(feature = "minicbor", n(4))]
    pub irk: Option<[u8; 16]>,
}

/// Most BLE bonds a tracker stores. Pairing another host while all are in use fails
/// with [`PairingError::BondsFull`](crate::v1::PairingError::BondsFull); remove one first.
///
/// Since: Unreleased.
pub const MAX_BONDS: usize = 4;

/// BLE address a unit advertises with, derived from its uuid (least significant byte first).
///
/// The top two bits are forced to `11`: the Linux kernel only stores bonds for a random
/// address that is static, so a unit whose uuid ends in another pattern could not bond with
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
