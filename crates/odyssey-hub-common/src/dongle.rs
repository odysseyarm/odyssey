//! Dongles as the hub lists them, and what comes of pairing with one.

use crate::firmware_version::FirmwareVersion;

/// A dongle that is plugged in.
#[derive(Clone, Debug, PartialEq)]
pub struct DongleInfo {
    /// Its USB serial number.
    pub id: String,
    /// Newest protocol version the dongle speaks.
    pub protocol_version: [u16; 3],
    /// Major, minor and patch. `[0, 0, 0]` if the dongle didn't say.
    pub firmware_version: [u32; 3],
    /// The full version. [`FirmwareVersion::default`] if the dongle didn't say, or nobody can read it.
    pub firmware_identity: FirmwareVersion,
    /// Bluetooth addresses of the connected trackers.
    pub connected_devices: Vec<[u8; 6]>,
    pub bonded_trackers: Vec<BondedTracker>,
    /// One that isn't ready has no versions and no trackers.
    pub state: DongleState,
}

/// A tracker that a dongle is paired with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondedTracker {
    /// Its Bluetooth address.
    pub address: [u8; 6],
    /// Empty if it has no name, or nobody knows it.
    pub name: String,
}

/// Whether the hub can talk to a dongle. It sends nothing to one that isn't ready.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DongleState {
    #[default]
    Ready,
    /// The firmware is from before wire protocol 1. It is updated through its bootloader.
    UpdateRequired,
    /// The firmware needs a newer protocol than this version of Odyssey Desktop speaks.
    DesktopUpdateRequired,
    /// The user may not open it. On Linux, the udev rules for Odyssey devices are missing.
    NoUsbPermission,
    /// Another program uses it.
    UsbInUse,
}

/// How pairing a tracker with a dongle ended. Both were plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DonglePairing {
    Paired,
    /// Paired, but another host holds the tracker's Bluetooth link. The tracker connects to the
    /// dongle once that link ends.
    ConnectedElsewhere,
    /// Not paired: every bond slot of the tracker is in use.
    BondsFull,
}
