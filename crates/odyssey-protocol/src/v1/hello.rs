use core::cmp::Ordering;

use odyssey_protocol_macros::protocol_type;

use super::{Capabilities, DeviceKind};
use crate::FirmwareVersionString;

/// The protocol version of the host opening the link.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostHello {
    /// Numeric wire protocol version of the host.
    pub protocol: [u16; 3],
}

impl HostHello {
    /// Hello sent by this build.
    pub const CURRENT: Self = Self {
        protocol: crate::DEVICE_PROTOCOL,
    };

    /// Whether the host can use this build's normal control and sensor streams.
    #[must_use]
    pub fn is_compatible(&self) -> bool {
        crate::version::protocol_compatibility(self.protocol).is_eq()
    }
}

/// Identity and limits of a unit, dongle or marker board, answering [`HostHello`].
///
/// The schema stays fixed so hosts can discover the updater on older firmware.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// What the sender is.
    pub kind: DeviceKind,
    /// USB product id, as in [`crate::ProductId`].
    pub product_id: u16,
    /// Hardware uuid, least significant byte first.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub serial: [u8; 6],
    /// Complete firmware identity, including build channel and dirty state.
    pub firmware_version: FirmwareVersionString,
    /// Numeric wire protocol version of the device.
    pub protocol: [u16; 3],
    /// [`crate::DATA_SCHEMA_HASH`] of the sender's build.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub data_schema_hash: [u8; 8],
    /// Features the sender implements.
    pub capabilities: Capabilities,
    /// OTA revision available on this link, or zero when the link does not support OTA.
    pub ota_revision: u8,
    /// Installed stage2 bootloader identity, empty when unavailable.
    pub bootloader_version: FirmwareVersionString,
    /// Running network-core identity, empty when unavailable.
    pub netcore_version: FirmwareVersionString,
    /// Largest transfer in bytes the sender accepts on this link. A host never sends more.
    pub max_message: u16,
}

impl Hello {
    /// An identity and capability reply for this build.
    #[must_use]
    pub fn new(
        kind: DeviceKind,
        product_id: u16,
        serial: [u8; 6],
        firmware_version: FirmwareVersionString,
        capabilities: Capabilities,
        max_message: u16,
    ) -> Self {
        Self {
            kind,
            product_id,
            serial,
            firmware_version,
            protocol: crate::DEVICE_PROTOCOL,
            data_schema_hash: crate::DATA_SCHEMA_HASH,
            capabilities,
            ota_revision: if capabilities.contains(Capabilities::OTA) {
                crate::OTA_PROTOCOL_REVISION
            } else {
                0
            },
            bootloader_version: FirmwareVersionString::default(),
            netcore_version: FirmwareVersionString::default(),
            max_message,
        }
    }

    /// Compares the device's compatibility family with this build's.
    #[must_use]
    pub fn protocol_compatibility(&self) -> Ordering {
        crate::version::protocol_compatibility(self.protocol)
    }

    /// The `[major, minor, patch]` that leads [`Self::firmware_version`], or zeros
    /// when it does not start with three dot-separated numbers.
    #[must_use]
    pub fn firmware_core(&self) -> [u32; 3] {
        let core = self
            .firmware_version
            .split(['-', '+'])
            .next()
            .unwrap_or_default();
        let mut parts = core.split('.').map(str::parse::<u32>);
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)), None) => [major, minor, patch],
            _ => [0; 3],
        }
    }
}
