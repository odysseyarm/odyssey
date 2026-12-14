//! Accessory profiles the dongle supports, relayed over its vendor USB bulk endpoints.
//! Addresses are in canonical MSB-first octet order, as they are displayed, unlike raw HCI
//! address bytes.
use crate::List;

/// Since: Odyssey Desktop 0.7.4.
pub const ACCESSORY_CAPACITY: usize = 3;
/// Since: Odyssey Desktop 0.7.4.
pub const TOTAL_CAPACITY: usize = crate::v1::MAX_DEVICES + ACCESSORY_CAPACITY;
/// Since: Odyssey Desktop 0.7.4.
pub const MAX_NOTIFICATION: usize = 64;
/// Since: Odyssey Desktop 0.7.4.
pub const MAX_PENDING_REQUESTS: usize = 8;
/// Since: Odyssey Desktop 0.7.4.
pub const REQUEST_TIMEOUT_MILLIS: u64 = 30_000;
/// Since: Odyssey Desktop 0.7.4.
pub const NUS_SERVICE_UUID: [u8; 16] = 0x6e400001_b5a3_f393_e0a9_e50e24dcca9eu128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const NUS_TX_UUID: [u8; 16] = 0x6e400003_b5a3_f393_e0a9_e50e24dcca9eu128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SERVICE_UUID: [u8; 16] = 0x6e400001_204d_616e_7469_732054656368u128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SHOT_UUID: [u8; 16] = 0x6e40000e_204d_616e_7469_732054656368u128.to_be_bytes();
/// Since: Odyssey Desktop 0.7.4.
pub const MANTIS_SHOT_MARKER: u8 = 1;

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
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
    /// Since: Odyssey Desktop 0.7.4.
    pub const fn service_uuid(self) -> [u8; 16] {
        match self {
            Self::MarkerControlBoard => crate::marker_control::SERVICE_UUID,
            Self::DryFireMag => NUS_SERVICE_UUID,
            Self::MantisX => MANTIS_SERVICE_UUID,
        }
    }
    /// Since: Odyssey Desktop 0.7.4.
    pub const fn characteristic_uuid(self) -> [u8; 16] {
        match self {
            Self::MarkerControlBoard => crate::marker_control::DEMAND_UUID,
            Self::DryFireMag => NUS_TX_UUID,
            Self::MantisX => MANTIS_SHOT_UUID,
        }
    }
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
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

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Wire baseline: mux protocol 0.4.0.
    Capabilities(),
    /// Wire baseline: mux protocol 0.4.0.
    Scan { enabled: bool },
    /// Wire baseline: mux protocol 0.4.0.
    Connect {
        address: [u8; 6],
        profile: Profile,
        enroll: bool,
    },
    /// Wire baseline: mux protocol 0.4.0.
    Disconnect { address: [u8; 6] },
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

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Wire baseline: mux protocol 0.4.0.
    Done(),
    /// Wire baseline: mux protocol 0.4.0.
    Capabilities(Capabilities),
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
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
            Self::Busy => "dongle accessory request queue full",
            Self::Capacity => "dongle accessory connection capacity exhausted",
            Self::NotConnected => "accessory not connected",
            Self::UnknownPeer => "accessory not discovered on selected dongle",
            Self::InvalidProfile => "accessory profile mismatch",
            Self::Security => "accessory secure enrollment or authentication failed",
            Self::BondStorage => "accessory bond persistence failed",
            Self::Timeout => "accessory BLE operation timed out",
            Self::Disconnected => "accessory disconnected",
            Self::Gatt => "accessory GATT operation failed",
            Self::NotificationTooLarge => "accessory notification exceeds wire limit",
        })
    }
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: u32,
    pub command: Command,
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub id: u32,
    pub result: Result<Reply, Error>,
}

/// Since: Odyssey Desktop 0.7.4.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Wire baseline: mux protocol 0.4.0.
    Discovered {
        address: [u8; 6],
        profile: Profile,
        name: List<u8, 32>,
    },
    /// Wire baseline: mux protocol 0.4.0.
    Connected { address: [u8; 6], profile: Profile },
    /// Wire baseline: mux protocol 0.4.0.
    Disconnected { address: [u8; 6] },
    /// Wire baseline: mux protocol 0.4.0.
    Notification {
        address: [u8; 6],
        profile: Profile,
        data: List<u8, MAX_NOTIFICATION>,
    },
    /// Wire baseline: mux protocol 0.4.0.
    Error { address: [u8; 6], error: Error },
    /// Wire baseline: mux protocol 0.4.0.
    PairingWindow {
        address: [u8; 6],
        seconds_remaining: u8,
    },
}
