//! The `Hello` exchange that opens every link: the host sends its protocol version, and the
//! device answers with its identity and limits, plus report schema fingerprints from a tracker.

use core::cmp::Ordering;

use odyssey_protocol_macros::protocol_type;

use super::{Capabilities, DeviceKind, ReportKind};
use crate::{FirmwareVersion, List};

const REPORT_SCHEMA_EXTENSION_TAG: u8 = 1;
const REPORT_SCHEMA_EXTENSION_LEN: usize = ReportKind::ALL.len() * 4;

/// Capacity of [`Hello::extensions`] in bytes.
///
/// Since: Unreleased.
pub const HELLO_EXTENSIONS_LEN: usize = 32;

const _: () = assert!(
    2 + REPORT_SCHEMA_EXTENSION_LEN <= HELLO_EXTENSIONS_LEN,
    "the schema fingerprints of every report have to fit a Hello"
);

/// The `Hello` that a host sends to open a link, carrying its protocol version.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostHello {
    /// Numeric wire protocol version of the host.
    pub protocol: [u16; 3],
}

impl HostHello {
    /// The `Hello` that this build sends.
    pub const CURRENT: Self = Self {
        protocol: crate::DEVICE_PROTOCOL,
    };

    /// Returns `true` if the host can use this build's normal control and sensor streams.
    #[must_use]
    pub fn is_compatible(&self) -> bool {
        crate::version::protocol_compatibility(self.protocol).is_eq()
    }
}

/// Identity and limits of a unit, dongle, or marker board, sent in answer to [`HostHello`].
///
/// The schema stays fixed, so hosts can discover the updater on older firmware. Data added
/// after a release goes into [`Self::extensions`], which keeps the key unchanged.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    /// Kind of device the sender is.
    pub kind: DeviceKind,
    /// USB product id, as in [`crate::ProductId`].
    pub product_id: u16,
    /// Hardware uuid, least significant byte first.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub serial: [u8; 6],
    /// Complete firmware identity, including build channel and dirty state.
    pub firmware_version: FirmwareVersion,
    /// Numeric wire protocol version of the device.
    pub protocol: [u16; 3],
    /// [`crate::DATA_SCHEMA_HASH`] of the sender's build.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub data_schema_hash: [u8; 8],
    /// Features the sender implements.
    pub capabilities: Capabilities,
    /// OTA revision available on this link, or zero when the link does not support OTA.
    pub ota_revision: u8,
    /// Identity of the installed stage2 bootloader, or unknown when it is not available.
    pub bootloader_version: FirmwareVersion,
    /// Identity of the running network-core firmware, or unknown when it is not available.
    pub netcore_version: FirmwareVersion,
    /// Largest transfer, in bytes, that the sender accepts on this link. A host never sends more.
    pub max_message: u16,
    /// Records of `tag u8, length u8, value` that later builds add. A receiver skips a tag it
    /// does not define. Tags are defined in this module.
    pub extensions: List<u8, HELLO_EXTENSIONS_LEN>,
}

impl Hello {
    /// Creates this build's `Hello`, with unknown bootloader and network-core versions.
    #[must_use]
    pub fn new(
        kind: DeviceKind,
        product_id: u16,
        serial: [u8; 6],
        firmware_version: FirmwareVersion,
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
            bootloader_version: FirmwareVersion::Unknown,
            netcore_version: FirmwareVersion::Unknown,
            max_message,
            extensions: if kind == DeviceKind::Tracker {
                Self::report_schema_extension()
            } else {
                List::default()
            },
        }
    }

    /// Returns whether the peer's schema for this compact report matches this build's.
    #[must_use]
    pub fn supports_report(&self, kind: ReportKind) -> bool {
        if self.kind != DeviceKind::Tracker {
            return false;
        }
        if self.data_schema_hash == crate::DATA_SCHEMA_HASH {
            return true;
        }
        let Some(value) = self.extension_records().find_map(|(extension_tag, value)| {
            (extension_tag == REPORT_SCHEMA_EXTENSION_TAG).then_some(value)
        }) else {
            return false;
        };
        if value.len() != REPORT_SCHEMA_EXTENSION_LEN {
            return false;
        }
        let start = kind as usize * 4;
        value[start..start + 4] == crate::schema::report_schema_fingerprint(kind)
    }

    /// Compares the device's compatibility family with this build's family.
    ///
    /// Returns `Ordering::Equal` if they match, `Ordering::Less` if the device's family is older,
    /// or `Ordering::Greater` if it is newer.
    #[must_use]
    pub fn protocol_compatibility(&self) -> Ordering {
        crate::version::protocol_compatibility(self.protocol)
    }

    /// Returns the `[major, minor, patch]` of [`Self::firmware_version`], or zeros when it is
    /// unknown.
    #[must_use]
    pub fn firmware_core(&self) -> [u32; 3] {
        self.firmware_version.core()
    }

    /// Returns an iterator over the `(tag, value)` records in [`Self::extensions`]. Iteration
    /// stops at the first record whose length runs past the end of the area.
    pub fn extension_records(&self) -> impl Iterator<Item = (u8, &[u8])> {
        let mut rest: &[u8] = &self.extensions;
        core::iter::from_fn(move || {
            let [tag, len, tail @ ..] = rest else {
                return None;
            };
            let value = tail.get(..usize::from(*len))?;
            rest = &tail[value.len()..];
            Some((*tag, value))
        })
    }

    fn report_schema_extension() -> List<u8, HELLO_EXTENSIONS_LEN> {
        let mut extensions = List::default();
        let _ = extensions.0.push(REPORT_SCHEMA_EXTENSION_TAG);
        let _ = extensions.0.push(REPORT_SCHEMA_EXTENSION_LEN as u8);
        for kind in ReportKind::ALL {
            for byte in crate::schema::report_schema_fingerprint(kind) {
                let _ = extensions.0.push(byte);
            }
        }
        extensions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_report_does_not_disable_compatible_neighbors() {
        let mut peer = Hello::new(
            DeviceKind::Tracker,
            0,
            [0; 6],
            FirmwareVersion::Unknown,
            Capabilities::default(),
            512,
        );
        peer.data_schema_hash[0] ^= 1;
        peer.extensions.0[2 + 4] ^= 1;
        assert!(peer.supports_report(ReportKind::Markers));
        assert!(!peer.supports_report(ReportKind::SparseMarkers));
        assert!(peer.supports_report(ReportKind::Imu));
        peer.extensions.0.pop();
        assert!(!peer.supports_report(ReportKind::Markers));
        peer.extensions.0.clear();
        assert!(!peer.supports_report(ReportKind::Markers));
        peer.data_schema_hash = crate::DATA_SCHEMA_HASH;
        assert!(peer.supports_report(ReportKind::Markers));
    }
}
