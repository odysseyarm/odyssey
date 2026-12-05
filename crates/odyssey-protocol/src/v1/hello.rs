use odyssey_protocol_macros::protocol_type;

use super::{Capabilities, DeviceKind};
use crate::FirmwareVersionString;

/// Inclusive protocol version range a peer speaks.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProtocolRange {
    /// Oldest version spoken.
    pub min: [u16; 3],
    /// Newest version spoken.
    pub max: [u16; 3],
}

impl ProtocolRange {
    /// Whether `version` lies in the range.
    #[must_use]
    pub fn contains(&self, version: [u16; 3]) -> bool {
        self.min <= version && version <= self.max
    }
}

/// Body of the first request on every link: the host's side of the handshake.
///
/// Firmware ignores it in protocol 0.6. It is the hook for firmware that serves two protocol
/// versions.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostHello {
    /// Versions the host speaks.
    pub protocol: ProtocolRange,
}

/// Identity and limits of a unit, dongle or marker board, answering [`HostHello`].
///
/// Every field is required in protocol 0.6. Fields added later are appended `Option`s.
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
    /// Firmware `[major, minor, patch]`.
    pub firmware_semver: [u32; 3],
    /// Complete firmware identity, including build channel and dirty state.
    pub firmware_version: FirmwareVersionString,
    /// Protocol versions the sender speaks.
    pub protocol: ProtocolRange,
    /// [`crate::DATA_SCHEMA_HASH`] of the sender's build.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub data_schema_hash: [u8; 8],
    /// Features the sender implements.
    pub capabilities: Capabilities,
    /// Largest transfer in bytes the sender accepts on this link. A host never sends more.
    pub max_message: u16,
}

impl Hello {
    /// A hello for this build: [`crate::PROTOCOL_RANGE`] and [`crate::DATA_SCHEMA_HASH`] filled in.
    #[must_use]
    pub fn new(
        kind: DeviceKind,
        product_id: u16,
        serial: [u8; 6],
        firmware_semver: [u32; 3],
        firmware_version: FirmwareVersionString,
        capabilities: Capabilities,
        max_message: u16,
    ) -> Self {
        Self {
            kind,
            product_id,
            serial,
            firmware_semver,
            firmware_version,
            protocol: crate::PROTOCOL_RANGE,
            data_schema_hash: crate::DATA_SCHEMA_HASH,
            capabilities,
            max_message,
        }
    }
}
