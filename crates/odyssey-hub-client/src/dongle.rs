//! Dongle information and state as the hub reports them, converted from the hub's messages.

use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server_interface as proto;

/// Information the hub reports about a dongle.
///
/// Converting from the hub's message rejects malformed hardware addresses and protocol version
/// fields that overflow.
///
/// Since: Odyssey Desktop 0.5.0 (earliest tagged release).
#[derive(Clone, Debug, PartialEq)]
pub struct DongleInfo {
    /// The hub's ID for the dongle, as passed to [`Client::start_dongle_pairing`].
    ///
    /// [`Client::start_dongle_pairing`]: crate::client::Client::start_dongle_pairing
    pub id: String,
    /// Newest protocol version the dongle speaks.
    pub protocol_version: [u16; 3],
    /// Firmware version as major, minor, and patch. It is `[0, 0, 0]` if the dongle did not
    /// report one.
    pub firmware_version: [u32; 3],
    /// Full firmware identity. It is [`FirmwareVersion::default`] if the dongle did not report
    /// one, or one that this client cannot read.
    ///
    /// Since: Unreleased.
    pub firmware_identity: FirmwareVersion,
    /// Addresses of the devices connected to the dongle.
    pub connected_devices: Vec<[u8; 6]>,
    /// The trackers that the dongle is paired with.
    ///
    /// Since: Unreleased.
    pub bonded_trackers: Vec<BondedTracker>,
    /// Whether the hub talks to the dongle. A dongle that is not ready reports no versions and
    /// no devices.
    ///
    /// Since: Unreleased.
    pub state: DongleState,
}

/// A tracker that a dongle is paired with.
///
/// Since: Unreleased.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondedTracker {
    /// Its Bluetooth address.
    pub address: [u8; 6],
    /// Its name. It is empty if the tracker has none, or the hub does not know it.
    pub name: String,
}

/// Whether the hub can talk to a dongle.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DongleState {
    /// The dongle answers and its devices are listed.
    #[default]
    Ready,
    /// The dongle firmware is older than wire protocol 1 and can be updated only through the
    /// bootloader.
    UpdateRequired,
    /// The dongle speaks a newer protocol than this version of Odyssey Desktop.
    DesktopUpdateRequired,
    /// The user may not open the dongle. This happens on Linux without the udev rules for Odyssey
    /// devices.
    NoUsbPermission,
    /// Another program uses the dongle.
    UsbInUse,
    /// The hub reports a state this client does not recognize.
    Unknown,
}

fn dongle_state(state: i32) -> DongleState {
    match proto::DongleState::try_from(state) {
        Ok(proto::DongleState::Ready) => DongleState::Ready,
        Ok(proto::DongleState::UpdateRequired) => DongleState::UpdateRequired,
        Ok(proto::DongleState::DesktopUpdateRequired) => DongleState::DesktopUpdateRequired,
        Ok(proto::DongleState::NoUsbPermission) => DongleState::NoUsbPermission,
        Ok(proto::DongleState::UsbInUse) => DongleState::UsbInUse,
        Err(_unknown) => DongleState::Unknown,
    }
}

impl TryFrom<proto::Dongle> for DongleInfo {
    type Error = &'static str;

    fn try_from(dongle: proto::Dongle) -> Result<Self, Self::Error> {
        Ok(Self {
            id: dongle.id,
            protocol_version: protocol_version_triplet(dongle.protocol_version)?,
            firmware_version: firmware_version_triplet(dongle.firmware_version),
            firmware_identity: proto::version_from_wire(dongle.firmware_version_string.as_deref()),
            connected_devices: addresses(&dongle.connected_devices)?,
            bonded_trackers: dongle
                .bonded_trackers
                .into_iter()
                .map(|tracker| {
                    Ok(BondedTracker {
                        address: address(&tracker.address)?,
                        name: tracker.name,
                    })
                })
                .collect::<Result<_, &'static str>>()?,
            state: dongle_state(dongle.state),
        })
    }
}

/// A protocol version the dongle did not report is `[0, 0, 0]`.
fn protocol_version_triplet(
    version: Option<proto::FirmwareVersion>,
) -> Result<[u16; 3], &'static str> {
    let Some(version) = version else {
        return Ok([0; 3]);
    };
    Ok([
        u16::try_from(version.major).map_err(|_conversion_error| "protocol major exceeds u16")?,
        u16::try_from(version.minor).map_err(|_conversion_error| "protocol minor exceeds u16")?,
        u16::try_from(version.patch).map_err(|_conversion_error| "protocol patch exceeds u16")?,
    ])
}

/// A version the dongle did not report is `[0, 0, 0]`.
fn firmware_version_triplet(version: Option<proto::FirmwareVersion>) -> [u32; 3] {
    version.map_or([0; 3], |version| {
        [version.major, version.minor, version.patch]
    })
}

/// Rejects a malformed list rather than silently hiding a connected device.
fn addresses(raw: &[Vec<u8>]) -> Result<Vec<[u8; 6]>, &'static str> {
    raw.iter().map(|bytes| address(bytes)).collect()
}

fn address(bytes: &[u8]) -> Result<[u8; 6], &'static str> {
    <[u8; 6]>::try_from(bytes)
        .map_err(|_conversion_error| "dongle hardware address must contain exactly 6 bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(major: u32, minor: u32, patch: u32) -> proto::FirmwareVersion {
        proto::FirmwareVersion {
            major,
            minor,
            patch,
        }
    }

    #[test]
    #[expect(
        deprecated,
        reason = "the wire message still carries the retired field"
    )]
    fn converts_versions() {
        let info = DongleInfo::try_from(proto::Dongle {
            id: "dongle-1".to_owned(),
            firmware_version: Some(version(1, 2, 3)),
            protocol_version: Some(version(4, 5, 6)),
            connected_devices: vec![],
            bonded_trackers: vec![proto::BondedTracker {
                address: vec![7; 6],
                name: "Rifle".to_owned(),
            }],
            state: proto::DongleState::UpdateRequired.into(),
            control_protocol_version: None,
            firmware_version_string: Some(
                "1.2.4-nightly.20261111.t201500.gabcdef012345".to_owned(),
            ),
        })
        .unwrap();
        assert_eq!(info.id, "dongle-1");
        assert_eq!(info.firmware_version, [1, 2, 3]);
        assert_eq!(
            info.firmware_identity.to_string(),
            "1.2.4-nightly.20261111.t201500.gabcdef012345"
        );
        assert_eq!(info.protocol_version, [4, 5, 6]);
        assert_eq!(info.state, DongleState::UpdateRequired);
        assert_eq!(
            info.bonded_trackers,
            [BondedTracker {
                address: [7; 6],
                name: "Rifle".to_owned(),
            }]
        );
    }

    #[test]
    fn malformed_addresses_are_refused() {
        DongleInfo::try_from(proto::Dongle {
            connected_devices: vec![vec![2; 5]],
            ..proto::Dongle::default()
        })
        .expect_err("an address of 5 bytes must be refused");
        DongleInfo::try_from(proto::Dongle {
            bonded_trackers: vec![proto::BondedTracker {
                address: vec![2; 5],
                name: String::new(),
            }],
            ..proto::Dongle::default()
        })
        .expect_err("so must one of a paired tracker");
        let info = DongleInfo::try_from(proto::Dongle {
            firmware_version: Some(version(65_536, 0, 0)),
            ..proto::Dongle::default()
        })
        .unwrap();
        assert_eq!(info.firmware_version, [65_536, 0, 0]);
    }

    #[test]
    fn a_version_added_later_keeps_the_dongle() {
        let info = DongleInfo::try_from(proto::Dongle {
            firmware_version: Some(version(1, 2, 3)),
            firmware_version_string: Some("1.2.3-rc.1".to_owned()),
            ..proto::Dongle::default()
        })
        .expect("version text does not invalidate dongles");
        assert_eq!(info.firmware_identity, FirmwareVersion::default());
        assert_eq!(info.firmware_version, [1, 2, 3]);
    }

    #[test]
    fn preserves_dongles_with_unknown_states() {
        let info = DongleInfo::try_from(proto::Dongle {
            state: 99,
            ..proto::Dongle::default()
        })
        .expect("unknown states do not invalidate dongles");
        assert_eq!(info.state, DongleState::Unknown);
    }
}
