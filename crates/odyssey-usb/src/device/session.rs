//! What a connection attempt found out before and while it said hello.

use odyssey_protocol::v1::Hello;
use odyssey_protocol::{DATA_SCHEMA_HASH, DEVICE_PROTOCOL, PROTOCOL_RANGE, USB_INTERFACE_PROTOCOL};

use super::VmDevice;
use crate::{Error, Result};

/// The outcome of connecting to a unit or dongle.
///
/// A USB device announces its protocol generation in `bInterfaceProtocol` of its vendor interface,
/// and the host reads it before it opens the device. Only a device of this generation is sent a
/// message. Every other link says hello first.
///
/// Since: Unreleased.
#[derive(Clone, Debug)]
pub enum Session<D = VmDevice> {
    /// The peer speaks this protocol and answered `Hello`.
    Ready {
        /// The open connection.
        device: D,
        /// What the peer reported about itself.
        hello: Box<Hello>,
    },
    /// The peer only speaks older wire protocols. Only USB DFU reaches it.
    UpdateRequired,
    /// The peer's minimum wire-protocol version exceeds the maximum supported by this build.
    /// It gets no control or streams until Desktop updates.
    DesktopUpdateRequired,
}

impl<D> Session<D> {
    /// The connected device.
    ///
    /// # Errors
    /// [`Error::UpdateRequired`] or [`Error::DesktopUpdateRequired`] for the other outcomes.
    pub fn into_device(self) -> Result<D> {
        match self {
            Self::Ready { device, .. } => Ok(device),
            Self::UpdateRequired => Err(Error::UpdateRequired),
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

/// The session for a peer that answered `Hello`: ready only when supported ranges overlap.
pub(super) fn judge<D>(device: D, hello: Hello) -> Session<D> {
    if hello.protocol.min > PROTOCOL_RANGE.max {
        return Session::DesktopUpdateRequired;
    }
    if hello.protocol.max < PROTOCOL_RANGE.min {
        return Session::UpdateRequired;
    }
    Session::Ready {
        device,
        hello: Box::new(hello),
    }
}

/// A unit and this build disagree about the data-channel schema.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaMismatch {
    /// Hash the unit reported.
    pub unit: [u8; 8],
    /// Hash of this build, [`DATA_SCHEMA_HASH`].
    pub host: [u8; 8],
}

/// Compares the unit's data-schema hash with this build's.
///
/// Only a unit whose latest supported protocol matches this build's is compared: the schema
/// of another version is expected to differ. The caller decides what a mismatch means, for
/// example to warn on a development build and refuse streams otherwise.
///
/// Since: Unreleased.
#[must_use]
pub fn schema_mismatch(hello: &Hello) -> Option<SchemaMismatch> {
    let same_protocol =
        hello.protocol.max == DEVICE_PROTOCOL && hello.protocol.min <= DEVICE_PROTOCOL;
    (same_protocol && hello.data_schema_hash != DATA_SCHEMA_HASH).then_some(SchemaMismatch {
        unit: hello.data_schema_hash,
        host: DATA_SCHEMA_HASH,
    })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::FirmwareVersionString;
    use odyssey_protocol::v1::{Capabilities, DeviceKind, ProtocolRange};

    use super::*;

    fn hello(protocol: ProtocolRange, hash: [u8; 8]) -> Hello {
        Hello {
            kind: DeviceKind::Tracker,
            product_id: 0x5210,
            serial: [0; 6],
            firmware_semver: [1, 0, 0],
            firmware_version: FirmwareVersionString::default(),
            protocol,
            data_schema_hash: hash,
            capabilities: Capabilities::default(),
            max_message: 512,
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
    fn disjoint_pre_one_protocol_ranges_are_gated() {
        for newer in [
            ProtocolRange {
                min: [0, 7, 0],
                max: [0, 7, 1],
            },
            ProtocolRange {
                min: [0, 6, 1],
                max: [0, 6, 1],
            },
        ] {
            assert!(matches!(
                judge((), hello(newer, DATA_SCHEMA_HASH)),
                Session::DesktopUpdateRequired
            ));
        }
        let older = ProtocolRange {
            min: [0, 5, 0],
            max: [0, 5, 9],
        };
        assert!(matches!(
            judge((), hello(older, DATA_SCHEMA_HASH)),
            Session::UpdateRequired
        ));
        for supported in [
            PROTOCOL_RANGE,
            ProtocolRange {
                min: [0, 6, 0],
                max: [0, 6, 1],
            },
            ProtocolRange {
                min: [0, 5, 0],
                max: [0, 7, 0],
            },
        ] {
            assert!(matches!(
                judge((), hello(supported, DATA_SCHEMA_HASH)),
                Session::Ready { .. }
            ));
        }
    }

    #[test]
    fn only_units_with_this_latest_protocol_compare_schema_hashes() {
        let other_hash = [0xAA; 8];
        assert_eq!(
            schema_mismatch(&hello(PROTOCOL_RANGE, other_hash)),
            Some(SchemaMismatch {
                unit: other_hash,
                host: DATA_SCHEMA_HASH
            })
        );
        assert_eq!(
            schema_mismatch(&hello(PROTOCOL_RANGE, DATA_SCHEMA_HASH)),
            None
        );
        let wider = ProtocolRange {
            min: [0, 6, 0],
            max: [0, 7, 0],
        };
        assert_eq!(schema_mismatch(&hello(wider, other_hash)), None);
        let same_latest = ProtocolRange {
            min: [0, 5, 0],
            max: DEVICE_PROTOCOL,
        };
        assert!(schema_mismatch(&hello(same_latest, other_hash)).is_some());
    }
}
