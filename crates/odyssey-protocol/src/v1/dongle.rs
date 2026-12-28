//! Messages between a host and a dongle: requests to the dongle itself, and transfers it relays
//! to and from connected trackers.

use odyssey_protocol_macros::protocol_type;

use super::{
    BondRecord, BondedDevice, Error, Hello, HostHello, MAX_RELAYED_TRANSFER, PairingResult,
    PairingStart,
};
use crate::{DeviceName, List, accessory};

/// Maximum number of trackers a dongle holds at once. One tracker's reports can take most of what
/// the radio carries, and accessories share the rest.
///
/// Since: Unreleased.
pub const MAX_DEVICES: usize = 1;

/// Which of a unit's two links a relayed transfer travels on.
///
/// BLE carries the two links on separate L2CAP channels, so a burst of reports cannot delay a
/// response.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(eq, eq_int, from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Requests, responses, events and images.
    Control,
    /// Streamed reports.
    Data,
}

/// Arguments of `UpdateBondName`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateBondName {
    /// Uuid of the bonded tracker.
    #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
    pub unit: [u8; 6],
    /// New name.
    pub name: DeviceName,
}

/// One OTA control exchange, data write, or notification read on a connected marker board.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub struct MarkerOtaExchange {
    /// Marker board address in display order.
    pub address: [u8; 6],
    /// A frame of at most [`MarkerOtaReply::max_frame`] bytes, or empty to wait for the
    /// oldest outstanding data notification.
    pub frame: super::OtaRequest,
}

/// Answer to a [`MarkerOtaExchange`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerOtaReply {
    /// `None` for a data write that was only queued. Only the later notification confirms
    /// progress.
    pub status: Option<super::OtaStatus>,
    /// Largest frame, in bytes, that the marker link carries, based on the negotiated ATT MTU.
    /// It is [`crate::marker_control::MAX_OTA_WRITE`] at the default MTU.
    pub max_frame: u16,
    /// Firmware identity the marker reported in its `Hello` on this connection.
    pub firmware_version: crate::FirmwareVersion,
}

/// Request from a host to a dongle.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum DongleRequest {
    /// Lists endpoint keys implemented by this firmware.
    SupportedEndpoints,
    /// First request on every link. Answered with [`DongleResponse::Hello`].
    Hello(HostHello),
    /// Lists the connected trackers. Answered with [`DongleResponse::Devices`].
    ListDevices,
    /// Subscribes to tracker connections. Answered with [`DongleResponse::Ok`]. After that, a
    /// [`DongleToHost::DevicesChanged`] follows whenever a tracker connects or disconnects.
    SubscribeDevices,
    /// Ends the subscription that `SubscribeDevices` started. Answered with [`DongleResponse::Ok`].
    UnsubscribeDevices,
    /// Lists the bonded trackers. Answered with [`DongleResponse::Bonds`].
    ListBonds,
    /// Removes every bond and stops any pairing in progress. Answered with [`DongleResponse::Ok`].
    ClearBonds,
    /// Stores a bond. Answered with [`DongleResponse::Ok`], or [`Error::Failed`] if the store is
    /// full.
    AddBond(BondRecord),
    /// Renames a bonded tracker. Answered with [`DongleResponse::Ok`], or
    /// [`Error::InvalidArgument`] if no bond has that uuid.
    UpdateBondName(UpdateBondName),
    /// Opens the pairing window. Answered with [`DongleResponse::Ok`] once the window is open. The
    /// outcome follows as [`DongleToHost::PairingResult`].
    StartPairing(PairingStart),
    /// Closes the pairing window. Answered with [`DongleResponse::Ok`]. If pairing was in
    /// progress, [`DongleToHost::PairingResult`] follows with
    /// [`PairingError::Cancelled`](super::PairingError::Cancelled).
    CancelPairing,
    /// Queues an accessory request. Answered with [`DongleResponse::Ok`] once queued, or
    /// [`Error::Busy`] if the queue is full. The result follows as
    /// [`DongleToHost::AccessoryCompletion`], carrying the request's own id.
    Accessory(accessory::Request),
    /// Exchanges one OTA frame with a marker board.
    MarkerOta(MarkerOtaExchange),
    /// Lists the marker boards the dongle is paired with. Answered with
    /// [`DongleResponse::AccessoryBonds`].
    ListAccessoryBonds,
    /// Removes the pairing with the marker board at this address. Answered with
    /// [`DongleResponse::Ok`], or [`Error::InvalidArgument`] if there is none.
    RemoveAccessoryBond([u8; 6]),
}

/// Successful answer to a [`DongleRequest`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum DongleResponse {
    /// The request succeeded and returns nothing.
    Ok,
    /// Answers [`DongleRequest::SupportedEndpoints`].
    SupportedEndpoints(List<super::WireKey, { super::MAX_SUPPORTED_ENDPOINTS }>),
    /// Answers [`DongleRequest::Hello`].
    Hello(Hello),
    /// Answers [`DongleRequest::ListDevices`]: uuids of the connected trackers.
    Devices(List<[u8; 6], MAX_DEVICES>),
    /// Answers [`DongleRequest::ListBonds`].
    Bonds(List<BondedDevice, MAX_DEVICES>),
    /// Answers [`DongleRequest::MarkerOta`].
    MarkerOta(MarkerOtaReply),
    /// Answers [`DongleRequest::ListAccessoryBonds`]: addresses in display order, the oldest
    /// pairing first.
    AccessoryBonds(List<[u8; 6], { accessory::BOND_CAPACITY }>),
}

/// Message from the host to the dongle.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum HostToDongle {
    /// A request to the dongle itself.
    Request {
        /// Request id, echoed by the response. Never 0.
        id: u16,
        /// What to do.
        body: DongleRequest,
    },
    /// One complete transfer for a tracker. An update-only dongle relays only bootstrap and OTA
    /// traffic.
    Relay {
        /// Uuid of the tracker.
        #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
        unit: [u8; 6],
        /// Link of the tracker the transfer is for.
        channel: Channel,
        /// At most [`MAX_RELAYED_TRANSFER`] bytes.
        bytes: List<u8, MAX_RELAYED_TRANSFER>,
    },
}

/// Message from the dongle to the host.
///
/// Since: Unreleased.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
// Firmware never receives a dongle message, so its build leaves the decoder out.
#[cfg_attr(
    all(feature = "serde", any(feature = "std", not(feature = "device"))),
    derive(serde::Deserialize)
)]
#[derive(odyssey_protocol_macros::PostcardSchema, Clone, Debug)]
pub enum DongleToHost {
    /// Answer to the request with the same `id`.
    Response {
        /// Id of the request.
        id: u16,
        /// Endpoint key echoed from the request, or the generic error key.
        key: super::WireKey,
        /// The answer, or the reason the dongle refused the request.
        result: Result<DongleResponse, Error>,
    },
    /// The set of connected trackers changed.
    DevicesChanged(List<[u8; 6], MAX_DEVICES>),
    /// Outcome of a pairing attempt.
    PairingResult(PairingResult),
    /// Result of an accessory request.
    AccessoryCompletion(accessory::Completion),
    /// Unsolicited accessory event.
    AccessoryEvent(accessory::Event),
    /// One complete transfer from a tracker.
    Relay {
        /// Uuid of the tracker.
        #[cfg_attr(feature = "serde", serde(with = "serde_bytes"))]
        unit: [u8; 6],
        /// Link the tracker sent the transfer on.
        channel: Channel,
        /// At most [`MAX_RELAYED_TRANSFER`] bytes.
        bytes: List<u8, MAX_RELAYED_TRANSFER>,
    },
}
