//! What a connection attempt found out before and while it said hello.

use odyssey_protocol::v1::Hello;
use odyssey_protocol::{DATA_SCHEMA_HASH, USB_INTERFACE_PROTOCOL};

use super::VmDevice;
use crate::{Error, Result};

/// The outcome of connecting to a unit or dongle.
///
/// A USB device announces its protocol generation in `bInterfaceProtocol` of its vendor interface,
/// and the host reads it before it opens the device. Only a device of this generation is sent a
/// message. Every other link says hello first.
#[derive(Clone, Debug)]
pub enum Session<D = VmDevice> {
    /// The peer speaks this protocol and answered `Hello`.
    Ready {
        /// The open connection.
        device: D,
        /// What the peer reported about itself.
        hello: Box<Hello>,
    },
    /// The peer needs a firmware update and supports the baseline updater on this link.
    UpdateOnly {
        /// The open connection, restricted to OTA.
        device: D,
        /// What the peer reported about itself.
        hello: Box<Hello>,
    },
    /// The peer only speaks older wire protocols. Only USB DFU reaches it.
    UpdateRequired,
    /// USB DFU is the only update path, but `Hello` identified the installed images.
    DfuOnly { hello: Box<Hello> },
    /// The peer belongs to a newer compatibility family.
    /// It gets no control or streams until Desktop updates.
    DesktopUpdateRequired,
}

impl<D> Session<D> {
    /// Returns the connected device.
    ///
    /// # Errors
    /// Returns [`Error::UpdateRequired`] or [`Error::DesktopUpdateRequired`] for the other
    /// outcomes.
    pub fn into_device(self) -> Result<D> {
        match self {
            Self::Ready { device, .. } => Ok(device),
            Self::UpdateRequired | Self::DfuOnly { .. } | Self::UpdateOnly { .. } => {
                Err(Error::UpdateRequired)
            }
            Self::DesktopUpdateRequired => Err(Error::DesktopUpdateRequired),
        }
    }
}

/// What a `bInterfaceProtocol` byte says about the device behind it.
pub(super) enum InterfaceGeneration {
    /// Speaks this protocol: open it and send `Hello`.
    Current,
    /// Fielded firmware: expose it for USB DFU only.
    BelowFloor,
    /// A newer generation: tell the user to update Desktop.
    Newer,
}

pub(super) fn interface_generation(interface_protocol: u8) -> InterfaceGeneration {
    match interface_protocol.cmp(&USB_INTERFACE_PROTOCOL) {
        std::cmp::Ordering::Equal => InterfaceGeneration::Current,
        std::cmp::Ordering::Less => InterfaceGeneration::BelowFloor,
        std::cmp::Ordering::Greater => InterfaceGeneration::Newer,
    }
}

/// The session for a peer that answered `Hello`.
pub(super) fn judge<D>(device: D, hello: Hello, allow_ota: bool) -> Session<D> {
    match hello.protocol_compatibility() {
        std::cmp::Ordering::Equal => Session::Ready {
            device,
            hello: Box::new(hello),
        },
        std::cmp::Ordering::Greater => Session::DesktopUpdateRequired,
        std::cmp::Ordering::Less
            if allow_ota && hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION =>
        {
            Session::UpdateOnly {
                device,
                hello: Box::new(hello),
            }
        }
        std::cmp::Ordering::Less if !allow_ota => Session::DfuOnly {
            hello: Box::new(hello),
        },
        std::cmp::Ordering::Less => Session::UpdateRequired,
    }
}

/// A unit and this build disagree about the data-channel schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaMismatch {
    /// Hash the unit reported.
    pub unit: [u8; 8],
    /// Hash of this build, [`DATA_SCHEMA_HASH`].
    pub host: [u8; 8],
}

/// Compares the unit's data-schema hash with this build's.
///
/// Only a peer in this build's protocol family is compared.
#[must_use]
pub fn schema_mismatch(hello: &Hello) -> Option<SchemaMismatch> {
    (hello.protocol_compatibility() == std::cmp::Ordering::Equal
        && hello.data_schema_hash != DATA_SCHEMA_HASH)
        .then_some(SchemaMismatch {
            unit: hello.data_schema_hash,
            host: DATA_SCHEMA_HASH,
        })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::{Capabilities, DeviceKind};
    use odyssey_protocol::{DEVICE_PROTOCOL, FirmwareVersion};

    use super::*;

    fn hello(protocol: [u16; 3], hash: [u8; 8]) -> Hello {
        Hello {
            kind: DeviceKind::Tracker,
            product_id: 0x5210,
            serial: [0; 6],
            firmware_version: FirmwareVersion::default(),
            protocol,
            data_schema_hash: hash,
            capabilities: Capabilities::default(),
            ota_revision: 0,
            bootloader_version: FirmwareVersion::default(),
            netcore_version: FirmwareVersion::default(),
            max_message: 512,
            extensions: odyssey_protocol::List::default(),
        }
    }

    #[test]
    fn interface_protocol_selects_the_generation() {
        assert!(matches!(
            interface_generation(0),
            InterfaceGeneration::BelowFloor
        ));
        assert!(matches!(
            interface_generation(USB_INTERFACE_PROTOCOL),
            InterfaceGeneration::Current
        ));
        assert!(matches!(
            interface_generation(USB_INTERFACE_PROTOCOL + 1),
            InterfaceGeneration::Newer
        ));
    }

    #[test]
    fn newer_patch_enters_ready_in_the_same_family() {
        let mut patch = DEVICE_PROTOCOL;
        patch[2] += 1;
        assert!(matches!(
            judge((), hello(patch, DATA_SCHEMA_HASH), true),
            Session::Ready { .. }
        ));
    }

    #[test]
    fn disjoint_families_keep_update_diagnosis() {
        assert!(matches!(
            judge((), hello([1, 0, 0], DATA_SCHEMA_HASH), true),
            Session::DesktopUpdateRequired
        ));
        assert!(matches!(
            judge((), hello([0, 5, 9], DATA_SCHEMA_HASH), true),
            Session::UpdateRequired
        ));
    }

    #[test]
    fn older_radio_peer_keeps_only_its_supported_updater() {
        let mut peer = hello([0, 5, 9], DATA_SCHEMA_HASH);
        peer.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
        assert!(matches!(
            judge((), peer.clone(), true),
            Session::UpdateOnly { .. }
        ));
        assert!(matches!(
            judge((), peer.clone(), false),
            Session::DfuOnly { hello } if hello.protocol == peer.protocol
        ));
        peer.ota_revision += 1;
        assert!(matches!(judge((), peer, true), Session::UpdateRequired));
    }

    #[test]
    fn schema_comparison_applies_only_to_compatible_families() {
        let other_hash = [0xAA; 8];
        assert_eq!(
            schema_mismatch(&hello(DEVICE_PROTOCOL, other_hash)),
            Some(SchemaMismatch {
                unit: other_hash,
                host: DATA_SCHEMA_HASH
            })
        );
        assert_eq!(
            schema_mismatch(&hello(DEVICE_PROTOCOL, DATA_SCHEMA_HASH)),
            None
        );
        assert_eq!(schema_mismatch(&hello([0, 5, 9], other_hash)), None);
    }
}
