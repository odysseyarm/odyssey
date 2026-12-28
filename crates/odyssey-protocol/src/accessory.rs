//! Commands, replies, and events for the BLE accessories that a dongle connects to, carried over
//! the dongle's vendor USB bulk endpoints.
//!
//! Addresses are written most significant byte first, as they are displayed, not in raw HCI byte
//! order.
//!
//! Since: Odyssey Desktop 0.7.4.
use crate::List;

/// Maximum number of accessories a dongle connects to at once.
///
/// Since: Odyssey Desktop 0.7.4.
pub const ACCESSORY_CAPACITY: usize = 3;
/// Maximum number of BLE connections a dongle holds: trackers plus accessories.
///
/// Since: Odyssey Desktop 0.7.4.
pub const TOTAL_CAPACITY: usize = crate::v1::MAX_DEVICES + ACCESSORY_CAPACITY;
/// Maximum number of marker boards a dongle stays paired with. Pairing another one fails with
/// [`Error::BondStorage`] until one of them is removed.
///
/// The dongle's stored record has this many places. With another number it no longer decodes, and
/// the dongle forgets its boards.
///
/// Since: Unreleased.
pub const BOND_CAPACITY: usize = 6;
/// Largest accessory notification payload, in bytes.
///
/// Since: Odyssey Desktop 0.7.4.
pub const MAX_NOTIFICATION: usize = 64;
/// Maximum number of accessory requests the host keeps in flight on one dongle.
///
/// Since: Odyssey Desktop 0.7.4.
pub const MAX_PENDING_REQUESTS: usize = 8;
/// How long the host waits for an accessory request to complete, in milliseconds.
///
/// Since: Odyssey Desktop 0.7.4.
pub const REQUEST_TIMEOUT_MILLIS: u64 = 30_000;
/// UUID of the Nordic UART Service, in canonical byte order.
///
/// Since: Odyssey Desktop 0.7.4.
pub const NUS_SERVICE_UUID: [u8; 16] = 0x6e400001_b5a3_f393_e0a9_e50e24dcca9eu128.to_be_bytes();
/// UUID of the Nordic UART Service TX characteristic, in canonical byte order.
///
/// Since: Odyssey Desktop 0.7.4.
pub const NUS_TX_UUID: [u8; 16] = 0x6e400003_b5a3_f393_e0a9_e50e24dcca9eu128.to_be_bytes();
/// UUID of the `MantisX` service, in canonical byte order.
///
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SERVICE_UUID: [u8; 16] = 0x6e400001_204d_616e_7469_732054656368u128.to_be_bytes();
/// UUID of the `MantisX` shot characteristic, in canonical byte order.
///
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SHOT_UUID: [u8; 16] = 0x6e40000e_204d_616e_7469_732054656368u128.to_be_bytes();
/// Notification value with which a `MantisX` reports a shot.
///
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SHOT_MARKER: u8 = 1;

/// Kind of accessory a dongle can connect to.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// Wire baseline: mux protocol 0.4.0.
    MarkerControlBoard,
    /// Wire baseline: mux protocol 0.4.0.
    DryFireMag,
    /// Wire baseline: mux protocol 0.4.0.
    MantisX,
}

impl Profile {
    /// Returns the UUID of the GATT service of this kind of accessory.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub const fn service_uuid(self) -> [u8; 16] {
        match self {
            Self::MarkerControlBoard => crate::marker_control::SERVICE_UUID,
            Self::DryFireMag => NUS_SERVICE_UUID,
            Self::MantisX => MANTIS_SERVICE_UUID,
        }
    }
    /// Returns the UUID of the characteristic that the dongle uses for this kind of accessory.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    pub const fn characteristic_uuid(self) -> [u8; 16] {
        match self {
            Self::MarkerControlBoard => crate::marker_control::DEMAND_UUID,
            Self::DryFireMag => NUS_TX_UUID,
            Self::MantisX => MANTIS_SHOT_UUID,
        }
    }
}

/// The dongle's connection capacity and how much of it is in use.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub total_capacity: u8,
    pub tracker_capacity: u8,
    pub accessory_capacity: u8,
    pub connected_trackers: u8,
    pub connected_accessories: u8,
    pub connecting_accessories: u8,
}

/// Accessory command from the host to a dongle.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Reads the dongle's [`Capabilities`]. Answered with [`Reply::Capabilities`].
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Capabilities(),
    /// Turns accessory scanning on or off.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Scan { enabled: bool },
    /// Connects to the accessory at `address`. With `enroll` set, the dongle also bonds with it.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Connect {
        address: [u8; 6],
        profile: Profile,
        enroll: bool,
    },
    /// Disconnects the accessory at `address`.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Disconnect { address: [u8; 6] },
    /// Renews (`active`) or clears the demand lease on a marker board.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    MarkerDemand { address: [u8; 6], active: bool },
    /// Writes the marker board's Mode characteristic and waits for the acknowledgement.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    MarkerMode {
        address: [u8; 6],
        mode: crate::marker_control::Mode,
    },
}

impl Command {
    /// Whether a dongle takes this command from a host of another protocol version. These are
    /// the commands that a host needs to update a marker board that is already enrolled.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn allowed_for_update(&self) -> bool {
        match self {
            Self::Capabilities() | Self::Scan { .. } | Self::Disconnect { .. } => true,
            Self::Connect {
                profile, enroll, ..
            } => matches!(profile, Profile::MarkerControlBoard) && !*enroll,
            Self::MarkerDemand { .. } | Self::MarkerMode { .. } => false,
        }
    }
}

/// Successful result of an accessory [`Command`].
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The command succeeded and returns nothing.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Done(),
    /// Answers [`Command::Capabilities`].
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Capabilities(Capabilities),
}

/// Reason an accessory command failed.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Wire baseline: mux protocol 0.4.0.
    Unsupported,
    /// Wire baseline: mux protocol 0.4.0.
    Busy,
    /// Wire baseline: mux protocol 0.4.0.
    Capacity,
    /// Wire baseline: mux protocol 0.4.0.
    NotConnected,
    /// Wire baseline: mux protocol 0.4.0.
    UnknownPeer,
    /// Wire baseline: mux protocol 0.4.0.
    InvalidProfile,
    /// Wire baseline: mux protocol 0.4.0.
    Security,
    /// Wire baseline: mux protocol 0.4.0.
    BondStorage,
    /// Wire baseline: mux protocol 0.4.0.
    Timeout,
    /// Wire baseline: mux protocol 0.4.0.
    Disconnected,
    /// Wire baseline: mux protocol 0.4.0.
    Gatt,
    /// Wire baseline: mux protocol 0.4.0.
    NotificationTooLarge,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "dongle firmware does not support accessories; update required",
            Self::Busy => "dongle accessory request queue is full",
            Self::Capacity => "dongle has no free accessory connection slot",
            Self::NotConnected => "accessory not connected",
            Self::UnknownPeer => "accessory not discovered on selected dongle",
            Self::InvalidProfile => "accessory profile mismatch",
            Self::Security => "accessory secure enrollment or authentication failed",
            Self::BondStorage => "could not save the accessory bond",
            Self::Timeout => "accessory BLE operation timed out",
            Self::Disconnected => "accessory disconnected",
            Self::Gatt => "accessory GATT operation failed",
            Self::NotificationTooLarge => "accessory notification exceeds wire limit",
        })
    }
}

/// An accessory command and the id that its [`Completion`] echoes.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u32,
    pub command: Command,
}

/// Result of the [`Request`] with the same `id`.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub id: u32,
    pub result: Result<Reply, Error>,
}

/// Unsolicited accessory event from a dongle.
///
/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A scan found an accessory.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Discovered {
        address: [u8; 6],
        profile: Profile,
        name: List<u8, 32>,
    },
    /// An accessory connected.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Connected { address: [u8; 6], profile: Profile },
    /// An accessory disconnected.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Disconnected { address: [u8; 6] },
    /// An accessory sent a notification of at most [`MAX_NOTIFICATION`] bytes.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    Notification {
        address: [u8; 6],
        profile: Profile,
        data: List<u8, MAX_NOTIFICATION>,
    },
    /// Wire baseline: mux protocol 0.4.0.
    Error { address: [u8; 6], error: Error },
    /// A marker board's pairing window is open, with `seconds_remaining` left.
    ///
    /// Wire baseline: mux protocol 0.4.0.
    PairingWindow {
        address: [u8; 6],
        seconds_remaining: u8,
    },
}
