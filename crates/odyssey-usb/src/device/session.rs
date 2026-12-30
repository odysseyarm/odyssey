//! What a connection attempt found out before and while it said hello.

use std::cmp::Ordering;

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
    DfuOnly {
        /// What the peer reported about itself.
        hello: Box<Hello>,
    },
    /// The unit speaks this protocol, but the dongle that reaches it is older and passes nothing
    /// on but updates.
    DongleUpdateRequired {
        /// What the unit reported about itself.
        hello: Box<Hello>,
    },
    /// The peer belongs to a newer compatibility family.
    /// It gets no control or streams until Desktop updates.
    DesktopUpdateRequired,
}

impl<D> Session<D> {
    /// Returns the connected device.
    ///
    /// # Errors
    /// Returns [`Error::UpdateRequired`], [`Error::DongleUpdateRequired`] or
    /// [`Error::DesktopUpdateRequired`] for the other outcomes.
    pub fn into_device(self) -> Result<D> {
        match self {
            Self::Ready { device, .. } => Ok(device),
            Self::UpdateRequired | Self::DfuOnly { .. } | Self::UpdateOnly { .. } => {
                Err(Error::UpdateRequired)
            }
            Self::DongleUpdateRequired { .. } => Err(Error::DongleUpdateRequired),
            Self::DesktopUpdateRequired => Err(Error::DesktopUpdateRequired),
        }
    }
}

/// The session for a USB device of another generation, as its `bInterfaceProtocol` byte says.
/// Such a device must not be sent any message. `None` for a device of this generation.
pub(super) fn refuse_generation<D>(interface_protocol: u8) -> Option<Session<D>> {
    match interface_protocol.cmp(&USB_INTERFACE_PROTOCOL) {
        Ordering::Equal => None,
        Ordering::Less => Some(Session::UpdateRequired),
        Ordering::Greater => Some(Session::DesktopUpdateRequired),
    }
}

/// Which updates go over the link to a peer, and so what is left of it when the peer is older.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Updates {
    /// None. A tracker gets new firmware through USB DFU.
    None,
    /// Those of the marker boards behind it, if the peer has the updater.
    MarkerBoards,
}

/// The session for a peer that answered `Hello`.
pub(super) fn judge<D>(device: D, hello: Hello, updates: Updates) -> Session<D> {
    let has_updater = hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION;
    let hello = Box::new(hello);
    match (hello.protocol_compatibility(), updates) {
        (Ordering::Greater, _) => Session::DesktopUpdateRequired,
        (Ordering::Equal, _) => Session::Ready { device, hello },
        (Ordering::Less, Updates::None) => Session::DfuOnly { hello },
        (Ordering::Less, Updates::MarkerBoards) if has_updater => {
            Session::UpdateOnly { device, hello }
        }
        (Ordering::Less, Updates::MarkerBoards) => Session::UpdateRequired,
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
    (hello.protocol_compatibility() == Ordering::Equal
        && hello.data_schema_hash != DATA_SCHEMA_HASH)
        .then_some(SchemaMismatch {
            unit: hello.data_schema_hash,
            host: DATA_SCHEMA_HASH,
        })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::FirmwareVersion;
    use odyssey_protocol::v1::{Capabilities, DeviceKind, HostHello};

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
            refuse_generation::<()>(0),
            Some(Session::UpdateRequired)
        ));
        assert!(refuse_generation::<()>(USB_INTERFACE_PROTOCOL).is_none());
        assert!(matches!(
            refuse_generation::<()>(USB_INTERFACE_PROTOCOL + 1),
            Some(Session::DesktopUpdateRequired)
        ));
    }

    #[test]
    fn protocol_updater_and_link_decide_the_session() {
        const UPDATER: u8 = odyssey_protocol::OTA_PROTOCOL_REVISION;
        let current = HostHello::TO_TRACKER.protocol;
        let newer_patch = [current[0], current[1], current[2] + 1];
        let older = [0, 5, 9];
        let newer = [1, 0, 0];
        for (updates, protocol, ota_revision, expected) in [
            (Updates::None, current, 0, "ready"),
            (Updates::None, newer_patch, UPDATER, "ready"),
            (Updates::None, older, 0, "DFU only"),
            (Updates::None, older, UPDATER, "DFU only"),
            (Updates::None, newer, UPDATER, "Desktop update"),
            (Updates::MarkerBoards, current, 0, "ready"),
            (Updates::MarkerBoards, newer_patch, UPDATER, "ready"),
            (Updates::MarkerBoards, older, 0, "update required"),
            (Updates::MarkerBoards, older, UPDATER, "update only"),
            (Updates::MarkerBoards, older, UPDATER + 1, "update required"),
            (Updates::MarkerBoards, newer, UPDATER, "Desktop update"),
        ] {
            let mut peer = hello(protocol, DATA_SCHEMA_HASH);
            peer.ota_revision = ota_revision;
            let (session, found) = match judge((), peer.clone(), updates) {
                Session::Ready { hello, .. } => ("ready", Some(hello)),
                Session::UpdateOnly { hello, .. } => ("update only", Some(hello)),
                Session::DfuOnly { hello } => ("DFU only", Some(hello)),
                Session::DongleUpdateRequired { hello } => ("dongle update", Some(hello)),
                Session::UpdateRequired => ("update required", None),
                Session::DesktopUpdateRequired => ("Desktop update", None),
            };
            assert_eq!(session, expected, "{updates:?} {protocol:?} {ota_revision}");
            assert!(found.is_none_or(|hello| *hello == peer));
        }
    }

    #[test]
    fn schema_comparison_applies_only_to_compatible_families() {
        let ours = HostHello::TO_TRACKER.protocol;
        let other_hash = [0xAA; 8];
        assert_eq!(
            schema_mismatch(&hello(ours, other_hash)),
            Some(SchemaMismatch {
                unit: other_hash,
                host: DATA_SCHEMA_HASH
            })
        );
        assert_eq!(schema_mismatch(&hello(ours, DATA_SCHEMA_HASH)), None);
        assert_eq!(schema_mismatch(&hello([0, 5, 9], other_hash)), None);
    }
}
