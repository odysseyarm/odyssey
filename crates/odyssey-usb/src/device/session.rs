//! What a connection attempt found out before and while it said hello.

use odyssey_protocol::v1::Hello;
use odyssey_protocol::{DATA_SCHEMA_HASH, PROTOCOL_RANGE, USB_INTERFACE_PROTOCOL};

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
    /// The peer needs a firmware update and supports the baseline updater on this link.
    UpdateOnly {
        /// The open connection, restricted to OTA.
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
            Self::UpdateRequired | Self::UpdateOnly { .. } => Err(Error::UpdateRequired),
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

/// The session for a peer that answered `Hello`: ready only after validating negotiated selection.
pub(super) fn judge<D>(device: D, hello: Hello, allow_ota: bool) -> Result<Session<D>> {
    if hello.protocol.min > hello.protocol.max {
        return Err(Error::unexpected(&hello));
    }
    if hello.protocol.min > PROTOCOL_RANGE.max {
        return match hello.selected_protocol {
            None => Ok(Session::DesktopUpdateRequired),
            Some(_) => Err(Error::unexpected(&hello)),
        };
    }
    if hello.protocol.max < PROTOCOL_RANGE.min {
        return match hello.selected_protocol {
            None if allow_ota && hello.ota_revision == odyssey_protocol::OTA_PROTOCOL_REVISION => {
                Ok(Session::UpdateOnly {
                    device,
                    hello: Box::new(hello),
                })
            }
            None => Ok(Session::UpdateRequired),
            Some(_) => Err(Error::unexpected(&hello)),
        };
    }
    // Both peers derive the selection from the two ranges, so any other answer is a protocol error.
    if hello.selected_protocol.is_none()
        || hello.selected_protocol != PROTOCOL_RANGE.common(&hello.protocol)
    {
        return Err(Error::unexpected(&hello));
    }
    Ok(Session::Ready {
        device,
        hello: Box::new(hello),
    })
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
/// Only a unit that selected a version of this build's range is compared: report schemas are
/// identical across one range and expected to differ outside it. The caller decides what a
/// mismatch means, for example to warn on a development build and refuse streams otherwise.
///
/// Since: Unreleased.
#[must_use]
pub fn schema_mismatch(hello: &Hello) -> Option<SchemaMismatch> {
    let same_range = hello
        .selected_protocol
        .is_some_and(|version| PROTOCOL_RANGE.contains(version));
    (same_range && hello.data_schema_hash != DATA_SCHEMA_HASH).then_some(SchemaMismatch {
        unit: hello.data_schema_hash,
        host: DATA_SCHEMA_HASH,
    })
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::v1::{Capabilities, DeviceKind, ProtocolRange};
    use odyssey_protocol::{DEVICE_PROTOCOL, FirmwareVersionString};

    use super::*;

    fn hello(protocol: ProtocolRange, hash: [u8; 8]) -> Hello {
        Hello {
            kind: DeviceKind::Tracker,
            product_id: 0x5210,
            serial: [0; 6],
            firmware_semver: [1, 0, 0],
            firmware_version: FirmwareVersionString::default(),
            protocol,
            selected_protocol: Some(DEVICE_PROTOCOL),
            data_schema_hash: hash,
            capabilities: Capabilities::default(),
            ota_revision: 0,
            ota_bootloader: [0; 3],
            ota_netcore: 0,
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
    fn negotiation_selects_common_implemented_protocol() {
        assert!(matches!(
            judge((), hello(PROTOCOL_RANGE, DATA_SCHEMA_HASH), true).expect("valid selection"),
            Session::Ready { .. }
        ));
    }

    #[test]
    fn disjoint_ranges_keep_update_diagnosis() {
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
                judge(
                    (),
                    Hello {
                        selected_protocol: None,
                        ..hello(newer, DATA_SCHEMA_HASH)
                    },
                    true,
                ),
                Ok(Session::DesktopUpdateRequired)
            ));
        }
        let older = ProtocolRange {
            min: [0, 5, 0],
            max: [0, 5, 9],
        };
        assert!(matches!(
            judge(
                (),
                Hello {
                    selected_protocol: None,
                    ..hello(older, DATA_SCHEMA_HASH)
                },
                true,
            ),
            Ok(Session::UpdateRequired)
        ));
    }

    #[test]
    fn older_radio_peer_keeps_only_its_supported_updater() {
        let mut peer = hello(
            ProtocolRange {
                min: [0, 5, 0],
                max: [0, 5, 9],
            },
            DATA_SCHEMA_HASH,
        );
        peer.selected_protocol = None;
        peer.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
        assert!(matches!(
            judge((), peer.clone(), true),
            Ok(Session::UpdateOnly { .. })
        ));
        assert!(matches!(
            judge((), peer.clone(), false),
            Ok(Session::UpdateRequired)
        ));
        peer.ota_revision += 1;
        assert!(matches!(judge((), peer, true), Ok(Session::UpdateRequired)));
    }

    #[test]
    fn malformed_or_invalid_negotiation_never_reaches_ready() {
        let malformed = ProtocolRange {
            min: [0, 7, 0],
            max: [0, 6, 0],
        };
        let unsupported_selection = Hello {
            selected_protocol: Some([0, 6, 1]),
            ..hello(
                ProtocolRange {
                    min: [0, 6, 0],
                    max: [0, 6, 1],
                },
                DATA_SCHEMA_HASH,
            )
        };
        let missing_selection = Hello {
            selected_protocol: None,
            ..hello(PROTOCOL_RANGE, DATA_SCHEMA_HASH)
        };
        let selection_outside_peer_range = Hello {
            selected_protocol: Some(DEVICE_PROTOCOL),
            ..hello(
                ProtocolRange {
                    min: [0, 7, 0],
                    max: [0, 7, 1],
                },
                DATA_SCHEMA_HASH,
            )
        };
        for invalid in [
            hello(malformed, DATA_SCHEMA_HASH),
            unsupported_selection,
            missing_selection,
            selection_outside_peer_range,
        ] {
            assert!(matches!(
                judge((), invalid, true),
                Err(Error::UnexpectedReply(_))
            ));
        }
    }

    #[test]
    fn schema_comparison_uses_selected_protocol() {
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
        let advertised_current_but_unselected = Hello {
            selected_protocol: None,
            ..hello(PROTOCOL_RANGE, other_hash)
        };
        assert_eq!(schema_mismatch(&advertised_current_but_unselected), None);
        let selected_other = Hello {
            selected_protocol: Some([0, 5, 0]),
            ..hello(PROTOCOL_RANGE, other_hash)
        };
        assert_eq!(schema_mismatch(&selected_other), None);
    }
}
