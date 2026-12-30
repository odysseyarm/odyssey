use odyssey_protocol_macros::protocol_type;

use super::PairingError;
use crate::DeviceName;

/// A bond for `AddBond` to store.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BondRecord {
    /// Identity address of the bonded host.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub addr: [u8; 6],
    /// Long-term key.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub ltk: [u8; 16],
    /// BLE security level the bond was made at.
    pub security_level: u8,
    /// Whether the slot holds a bond.
    pub bonded: bool,
    /// Identity resolving key. It is a plain array because `serde_bytes` does not cover an
    /// `Option`.
    pub irk: Option<[u8; 16]>,
}

impl BondRecord {
    /// The bond with `peer` for a key that a computer made and gives to both sides over USB.
    ///
    /// Nobody can listen in on a cable, so the bond counts as authenticated. There is no identity
    /// resolving key because Odyssey devices never change their address.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn with_key(peer: [u8; 6], ltk: [u8; 16]) -> Self {
        /// LE security mode 1 level 3, as trouble-host counts it.
        const ENCRYPTED_AUTHENTICATED: u8 = 2;
        Self {
            addr: peer,
            ltk,
            security_level: ENCRYPTED_AUTHENTICATED,
            bonded: true,
            irk: None,
        }
    }
}

/// Identity address of a bonded host, for `RemoveBond`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BondRef {
    /// Identity address of the bonded host.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub addr: [u8; 6],
}

/// One stored bond, as listed by `ListBonds`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BondSlot {
    /// Identity address of the bonded host.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub addr: [u8; 6],
    /// Whether this host currently holds the unit's BLE link.
    pub connected: bool,
}

/// A paired peer. For a tracker, the peer is a host. For a dongle, the peer is a tracker.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BondedDevice {
    /// Identity address or uuid of the peer.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub addr: [u8; 6],
    /// Name the peer reported.
    pub name: DeviceName,
}

/// Arguments of `StartPairing`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(get_all, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingStart {
    /// How long the unit accepts a new host, in milliseconds.
    pub timeout_ms: u32,
}

/// Outcome of a pairing attempt, sent unsolicited when the attempt ends.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingResult {
    /// The new bond, or the reason no bond was made.
    pub result: Result<BondedDevice, PairingError>,
}
