use odyssey_protocol_macros::protocol_type;

/// Feature bits in [`Hello::capabilities`](super::Hello::capabilities).
///
/// A host decides whether to use a feature by checking its bit, never by comparing versions. Bits
/// that a newer peer defines are kept through a decode and re-encode.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities(pub u32);

impl Capabilities {
    /// The device sends battery reports on the data channel.
    pub const BATTERY_STREAM: Self = Self(1 << 0);
    /// The device reports its network core version.
    pub const NETCORE_VERSION: Self = Self(1 << 1);
    /// The device picks its transport mode on its own.
    pub const AUTO_TRANSPORT: Self = Self(1 << 2);
    /// The device reports its bootloader version.
    pub const BOOTLOADER_VERSION: Self = Self(1 << 3);
    /// The device stores several bonds and can list and remove them one at a time.
    pub const BOND_MANAGEMENT: Self = Self(1 << 4);
    /// The device's BLE address is derived from its uuid, with the static random bits set. See
    /// [`crate::control::ble_address`].
    pub const DERIVED_BLE_ADDRESS: Self = Self(1 << 5);
    /// The device accepts marker hints.
    pub const MARKER_HINT: Self = Self(1 << 6);
    /// The device accepts OTA updates over the control channel.
    pub const OTA: Self = Self(1 << 7);
    /// The device accepts control messages over BLE.
    pub const DEVICE_CONTROL: Self = Self(1 << 8);
    /// The device reports its full firmware identity.
    pub const FIRMWARE_IDENTITY: Self = Self(1 << 9);

    /// Returns `true` if every bit of `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns the bits set in either `self` or `other`.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl core::ops::BitOr for Capabilities {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}
