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

    /// Newest version in both ranges, or `None` when a range is inverted or they do not overlap.
    ///
    /// A build speaks every version of its range, so two builds whose ranges overlap use the
    /// newest version they share.
    #[must_use]
    pub fn common(&self, other: &Self) -> Option<[u16; 3]> {
        let newest = self.max.min(other.max);
        (self.min <= self.max && other.min <= other.max && self.min.max(other.min) <= newest)
            .then_some(newest)
    }
}

/// The host advertises its supported range; the responder selects an implemented version shared
/// by both peers.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostHello {
    /// Versions the host speaks.
    pub protocol: ProtocolRange,
}

/// Identity and limits of a unit, dongle or marker board, answering [`HostHello`].
///
/// Every field is required in protocol 0.6. Hosts update released units through this exchange,
/// so its schema stays fixed and a test pins its key.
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
    /// OTA revision available on this link, or zero when the link does not support OTA.
    pub ota_revision: u8,
    /// Installed bootloader version for radio update eligibility, or zero if unavailable.
    pub ota_bootloader: [u32; 3],
    /// Installed network-core release, or zero if unavailable.
    pub ota_netcore: u16,
    /// Largest transfer in bytes the sender accepts on this link. A host never sends more.
    pub max_message: u16,
    /// Protocol version selected for this link, or `None` when peers have no common implementation.
    ///
    /// Since: Unreleased.
    pub selected_protocol: Option<[u16; 3]>,
}

impl Hello {
    /// A hello for this build with `selected_protocol` unset until [`Hello::negotiate`] runs.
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
            ota_revision: if capabilities.contains(Capabilities::OTA) {
                crate::OTA_PROTOCOL_REVISION
            } else {
                0
            },
            ota_bootloader: [0; 3],
            ota_netcore: 0,
            max_message,
            selected_protocol: None,
        }
    }

    /// Selects the newest protocol version shared with `host`.
    ///
    /// Invalid or disjoint ranges leave `selected_protocol` unset while preserving the advertised
    /// device range for compatibility diagnosis.
    #[must_use]
    pub fn negotiate(mut self, host: HostHello) -> Self {
        self.selected_protocol = self.protocol.common(&host.protocol);
        self
    }
}
#[cfg(test)]
mod tests {
    use super::{Capabilities, DeviceKind, Hello, HostHello, ProtocolRange};
    use crate::FirmwareVersionString;

    fn hello(protocol: ProtocolRange) -> Hello {
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            0x5210,
            [0; 6],
            [1, 0, 0],
            FirmwareVersionString::default(),
            Capabilities::default(),
            512,
        );
        hello.protocol = protocol;
        hello
    }

    fn host(protocol: ProtocolRange) -> HostHello {
        HostHello { protocol }
    }

    #[test]
    fn peers_one_patch_apart_select_the_older_version() {
        let older = ProtocolRange {
            min: [0, 6, 0],
            max: [0, 6, 0],
        };
        let newer = ProtocolRange {
            min: [0, 6, 0],
            max: [0, 6, 1],
        };
        assert_eq!(older.common(&newer), Some([0, 6, 0]));
        assert_eq!(newer.common(&older), Some([0, 6, 0]));
        assert_eq!(
            hello(newer).negotiate(host(older)).selected_protocol,
            Some([0, 6, 0])
        );
        assert_eq!(
            hello(older).negotiate(host(newer)).selected_protocol,
            Some([0, 6, 0])
        );
    }

    #[test]
    fn negotiation_selects_only_common_implemented_version() {
        let unnegotiated = hello(crate::PROTOCOL_RANGE);
        assert_eq!(unnegotiated.selected_protocol, None);
        let selected = unnegotiated.negotiate(host(crate::PROTOCOL_RANGE));
        assert_eq!(selected.selected_protocol, Some(crate::DEVICE_PROTOCOL));
    }

    #[test]
    fn disjoint_or_malformed_ranges_do_not_select() {
        for protocol in [
            ProtocolRange {
                min: [0, 5, 0],
                max: [0, 5, 9],
            },
            ProtocolRange {
                min: [0, 7, 0],
                max: [0, 6, 0],
            },
        ] {
            let response = hello(protocol).negotiate(host(crate::PROTOCOL_RANGE));
            assert_eq!(response.selected_protocol, None);
            assert_eq!(response.protocol, protocol);
        }
        let invalid_host = host(ProtocolRange {
            min: [0, 7, 0],
            max: [0, 6, 0],
        });
        assert_eq!(
            hello(crate::PROTOCOL_RANGE)
                .negotiate(invalid_host)
                .selected_protocol,
            None
        );
    }
}
