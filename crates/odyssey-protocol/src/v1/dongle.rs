use odyssey_protocol_macros::protocol_type;

use super::{
    BondRecord, BondedDevice, Error, Hello, HostHello, MAX_RELAYED_TRANSFER, PairingResult,
    PairingStart,
};
use crate::{DeviceName, List, accessory};

/// Trackers a dongle holds at once.
///
/// Since: Unreleased.
pub const MAX_DEVICES: usize = 3;

/// Which of a unit's two links a relayed transfer travels on.
///
/// BLE carries the two on separate L2CAP channels so a burst of reports cannot delay a
/// response.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(eq, eq_int))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Requests, responses and events.
    Control,
    /// Streamed reports and image data.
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

/// What a host asks a dongle.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum DongleRequest {
    /// First request on every link. Answered with [`DongleResponse::Hello`].
    Hello(HostHello),
    /// Answered with [`DongleResponse::Devices`].
    ListDevices,
    /// Answered with [`DongleResponse::Ok`]; a [`DongleToHost::DevicesChanged`] follows
    /// whenever a tracker connects or disconnects.
    SubscribeDevices,
    /// Answered with [`DongleResponse::Ok`].
    UnsubscribeDevices,
    /// Answered with [`DongleResponse::Bonds`].
    ListBonds,
    /// Answered with [`DongleResponse::Ok`].
    ClearBonds,
    /// Answered with [`DongleResponse::Ok`], or [`Error::Failed`] when the store is full.
    AddBond(BondRecord),
    /// Answered with [`DongleResponse::Ok`], or [`Error::InvalidArgument`] for an unknown unit.
    UpdateBondName(UpdateBondName),
    /// Answered with [`DongleResponse::Ok`] when the window opens; the outcome follows as
    /// [`DongleToHost::PairingResult`].
    StartPairing(PairingStart),
    /// Answered with [`DongleResponse::Ok`].
    CancelPairing,
    /// Queues an accessory request. Answered with [`DongleResponse::Ok`] once queued, or
    /// [`Error::Busy`] when the queue is full; the result follows as
    /// [`DongleToHost::AccessoryCompletion`] carrying the request's own id.
    Accessory(accessory::Request),
}

/// Successful answer to a [`DongleRequest`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum DongleResponse {
    /// The request succeeded and returns nothing.
    Ok,
    /// Answers [`DongleRequest::Hello`].
    Hello(Hello),
    /// Answers [`DongleRequest::ListDevices`]: uuids of the connected trackers.
    Devices(List<[u8; 6], MAX_DEVICES>),
    /// Answers [`DongleRequest::ListBonds`].
    Bonds(List<BondedDevice, MAX_DEVICES>),
}

/// Host to dongle.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug)]
pub enum HostToDongle {
    /// A request to the dongle itself.
    Request {
        /// Echoed by the response. Never 0.
        id: u16,
        /// What to do.
        body: DongleRequest,
    },
    /// One complete transfer for a tracker. The dongle does not decode it, so a tracker of any
    /// protocol version relays; it checks the length against its buffers only.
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

/// Dongle to host.
///
/// Since: Unreleased.
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
// Firmware never receives a dongle message, so its build leaves the decoder out.
#[cfg_attr(
    all(feature = "serde", any(feature = "std", not(feature = "device"))),
    derive(serde::Deserialize)
)]
#[cfg_attr(feature = "schema", derive(odyssey_protocol_macros::PostcardSchema))]
#[derive(Clone, Debug)]
pub enum DongleToHost {
    /// Answer to the request with the same `id`.
    Response {
        /// Id of the request.
        id: u16,
        /// The answer, or why the dongle refused.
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
        /// Link the tracker sent it on.
        channel: Channel,
        /// At most [`MAX_RELAYED_TRANSFER`] bytes.
        bytes: List<u8, MAX_RELAYED_TRANSFER>,
    },
}

#[cfg(feature = "serde")]
message!(HostToDongle, 2, requests = 0);
#[cfg(feature = "serde")]
message!(DongleToHost, 6);
