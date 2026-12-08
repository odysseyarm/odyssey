use std::time::Duration;

use odyssey_protocol::v1::frame::WriteError;
use odyssey_protocol::v1::{PairingError, TransportMode};

use crate::device::StreamKind;

/// Everything that can go wrong talking to a vision module or a dongle.
///
/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Opening the device or claiming one of its interfaces failed.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("opening the USB device failed")]
    Open(#[from] nusb::Error),
    /// The device has no vendor-specific (class 0xFF) interface.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("the device has no vendor-specific interface")]
    NoVendorInterface,
    /// A bulk endpoint the protocol needs is missing from the interface.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("bulk endpoint {address:#04x} is not available")]
    Endpoint {
        /// Since: Odyssey Desktop 0.7.0.
        address: u8,
        /// Since: Odyssey Desktop 0.7.0.
        #[source]
        source: nusb::Error,
    },
    /// A control transfer failed on the bus.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("USB control transfer failed")]
    Transfer(#[from] nusb::transfer::TransferError),
    /// The link to the device is gone: the device was unplugged, the dongle
    /// lost it, or the transport was shut down. Retrying will not help.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("the link to the device is closed")]
    Closed,
    /// Every request id is waiting on a reply. Transient.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("too many requests in flight")]
    Busy,
    /// A message does not fit one transfer of this link.
    ///
    /// Since: Unreleased.
    #[error("message does not fit the link: {0}")]
    MessageTooLarge(WriteError),
    /// The dongle completed an accessory request with a failure.
    ///
    /// Since: Odyssey Desktop 0.7.4.
    #[error("dongle accessory operation failed: {0}")]
    Accessory(odyssey_protocol::accessory::Error),
    /// No reply arrived in time.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("no reply within {0:?}")]
    Timeout(Duration),
    /// The request was resent and every attempt timed out.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("no reply after {attempts} attempts of {per_attempt:?}")]
    NoResponse {
        /// Since: Odyssey Desktop 0.7.0.
        attempts: usize,
        /// Since: Odyssey Desktop 0.7.0.
        per_attempt: Duration,
    },
    /// The device answered with a message the request does not expect. Holds the
    /// `Debug` form of that message.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("unexpected reply: {0}")]
    UnexpectedReply(String),
    /// The device is not in the transport mode the operation needs.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("the device is in {actual:?} mode, not {expected:?}")]
    WrongTransportMode {
        /// Since: Odyssey Desktop 0.7.0.
        expected: TransportMode,
        /// Since: Odyssey Desktop 0.7.0.
        actual: TransportMode,
    },
    /// A stream of this kind is already open on the device.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("a {0:?} stream is already open")]
    StreamOpen(StreamKind),
    /// An argument is outside what the protocol can carry.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// A pairing attempt ended without a bond.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("pairing failed: {0:?}")]
    Pairing(PairingError),
    /// The device holds no bond with the address a removal named.
    ///
    /// Since: Unreleased.
    #[error("the device has no bond with that address")]
    BondNotFound,
    /// Since: Unreleased.
    #[error("Bluetooth link to the unit failed")]
    Bluetooth(#[from] std::io::Error),
    /// A camera model read from the device is not a valid intrinsics matrix.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("the device holds an invalid camera model: {0}")]
    InvalidCameraModel(String),
    /// Image data is supported only on a direct USB data link.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("live images require a direct USB connection")]
    ImageUsbRequired,
    /// Firmware explicitly refuses capture.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("this firmware does not support live image capture")]
    ImageUnsupported,
    /// A truthful firmware status rejected or ended capture.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("image capture status: {0:?}")]
    ImageStatus(odyssey_protocol::image::ImageStatusCode),
    /// A malformed frame was discarded without exposing partial pixels.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[error("invalid image frame: {0}")]
    InvalidImage(&'static str),
    /// The peer answered a request with an error code. [`odyssey_protocol::v1::Error::Unsupported`]
    /// means it does not implement the request.
    ///
    /// Since: Unreleased.
    #[error("the device refused the request: {0:?}")]
    Device(odyssey_protocol::v1::Error),
    /// The peer only speaks older wire protocols: update it through USB DFU.
    ///
    /// Since: Unreleased.
    #[error("firmware uses an unsupported older wire protocol; update it over USB")]
    UpdateRequired,
    /// The peer's minimum wire-protocol version exceeds the maximum supported by this build.
    ///
    /// Since: Unreleased.
    #[error("firmware requires a newer Odyssey Desktop")]
    DesktopUpdateRequired,
    /// The unit reached over Bluetooth or a dongle does not answer the wire-protocol `Hello`.
    /// It can only be updated over USB.
    ///
    /// Since: Unreleased.
    #[error("the unit does not answer the wire-protocol Hello; connect it over USB to update")]
    ConnectOverUsb,
}

impl Error {
    /// An unexpected reply, recorded by its `Debug` form.
    pub(crate) fn unexpected(reply: &impl std::fmt::Debug) -> Self {
        Self::UnexpectedReply(format!("{reply:?}"))
    }

    /// Whether the peer answered that it does not implement the request.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Device(odyssey_protocol::v1::Error::Unsupported))
    }
}

/// Since: Odyssey Desktop 0.7.0.
pub type Result<T, E = Error> = std::result::Result<T, E>;
