use odyssey_protocol_macros::protocol_type;

/// Feature bits in [`Hello::capabilities`](super::Hello::capabilities). A host gates a feature
/// on its bit, never on a version comparison. Bits a newer peer defines survive a decode and
/// re-encode.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities(pub u32);

impl Capabilities {
    /// Battery reports on the data channel.
    pub const BATTERY_STREAM: Self = Self(1 << 0);
    /// Net core release is readable.
    pub const NETCORE_RELEASE: Self = Self(1 << 1);
    /// Transport mode switches automatically.
    pub const AUTO_TRANSPORT: Self = Self(1 << 2);
    /// Bootloader version is readable.
    pub const BOOTLOADER_VERSION: Self = Self(1 << 3);
    /// Multi-bond list and remove.
    pub const BOND_MANAGEMENT: Self = Self(1 << 4);
    /// BLE address derived from the uuid with the static-random bits set.
    pub const DERIVED_BLE_ADDRESS: Self = Self(1 << 5);
    /// Marker hints are accepted.
    pub const MARKER_HINT: Self = Self(1 << 6);
    /// OTA over the control channel.
    pub const OTA: Self = Self(1 << 7);
    /// Control messages over BLE.
    pub const DEVICE_CONTROL: Self = Self(1 << 8);
    /// Full firmware identity string is readable.
    pub const FIRMWARE_IDENTITY: Self = Self(1 << 9);

    /// Whether every bit of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Bits set in either.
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
