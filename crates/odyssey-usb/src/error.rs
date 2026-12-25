use std::time::Duration;

use odyssey_protocol::v1::frame::WriteError;
use odyssey_protocol::v1::{PairingError, TransportMode};

use crate::device::StreamKind;

/// Everything that can go wrong talking to a vision module or a dongle.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Opening the device or claiming one of its interfaces failed.
    #[error("opening the USB device failed")]
    Open(#[from] nusb::Error),
    /// The device has no vendor-specific (class 0xFF) interface.
    #[error("the device has no vendor-specific interface")]
    NoVendorInterface,
    /// A bulk endpoint the protocol needs is missing from the interface.
    #[error("bulk endpoint {address:#04x} is not available")]
    Endpoint {
        address: u8,
        #[source]
        source: nusb::Error,
    },
    /// A control transfer failed on the bus.
    #[error("USB control transfer failed")]
    Transfer(#[from] nusb::transfer::TransferError),
    /// The link to the device is gone: the device was unplugged, the dongle
    /// lost it, or the transport was shut down. Retrying will not help.
    #[error("the link to the device is closed")]
    Closed,
    /// Every request id is waiting on a reply. Transient.
    #[error("too many requests in flight")]
    Busy,
    /// A message does not fit one transfer of this link.
    #[error("message does not fit the link: {0}")]
    MessageTooLarge(WriteError),
    /// The dongle completed an accessory request with a failure.
    #[error("dongle accessory operation failed: {0}")]
    Accessory(odyssey_protocol::accessory::Error),
    /// No reply arrived in time.
    #[error("no reply within {0:?}")]
    Timeout(Duration),
    /// The request was resent and every attempt timed out.
    #[error("no reply after {attempts} attempts of {per_attempt:?}")]
    NoResponse {
        attempts: usize,
        per_attempt: Duration,
    },
    /// The device answered with a message the request does not expect. Holds the
    /// `Debug` form of that message.
    #[error("unexpected reply: {0}")]
    UnexpectedReply(String),
    /// The device is not in the transport mode the operation needs.
    #[error("the device is in {actual:?} mode, not {expected:?}")]
    WrongTransportMode {
        expected: TransportMode,
        actual: TransportMode,
    },
    /// A stream of this kind is already open on the device.
    #[error("a {0:?} stream is already open")]
    StreamOpen(StreamKind),
    /// An argument is outside what the protocol can carry.
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    /// A pairing attempt ended without a bond.
    #[error("pairing failed: {0:?}")]
    Pairing(PairingError),
    /// Pairing was started again while this attempt ran. The newer attempt gets the outcome.
    #[error("pairing was started again")]
    PairingReplaced,
    /// The device holds no bond with the address a removal named.
    #[error("the device has no bond with that address")]
    BondNotFound,
    /// A Bluetooth socket to the unit failed.
    #[error("Bluetooth link to the unit failed")]
    Bluetooth(#[from] std::io::Error),
    /// A camera model read from the device is not a valid intrinsics matrix.
    #[error("the device holds an invalid camera model: {0}")]
    InvalidCameraModel(String),
    /// Image data is supported only on a direct USB data link.
    #[error("live images require a direct USB connection")]
    ImageUsbRequired,
    /// Firmware explicitly refuses capture.
    #[error("this firmware does not support live image capture")]
    ImageUnsupported,
    /// The firmware's image status rejected or ended capture.
    #[error("image capture status: {0:?}")]
    ImageStatus(odyssey_protocol::image::ImageStatusCode),
    /// A malformed frame was discarded without exposing partial pixels.
    #[error("invalid image frame: {0}")]
    InvalidImage(&'static str),
    /// The peer answered a request with an error code. [`odyssey_protocol::v1::Error::Unsupported`]
    /// means it does not implement the request.
    #[error("the device refused the request: {0:?}")]
    Device(odyssey_protocol::v1::Error),
    /// The peer only speaks older wire protocols: update it through USB DFU.
    #[error("firmware uses an unsupported older wire protocol; update it over USB")]
    UpdateRequired,
    /// The peer's minimum wire-protocol version exceeds the maximum supported by this build.
    #[error("firmware requires a newer Odyssey Desktop")]
    DesktopUpdateRequired,
    /// The unit reached over Bluetooth or a dongle does not answer the wire-protocol `Hello`.
    /// It can only be updated over USB.
    #[error("the unit does not answer the wire-protocol Hello; connect it over USB to update")]
    ConnectOverUsb,
}

impl Error {
    /// An unexpected reply, recorded by its `Debug` form.
    pub(crate) fn unexpected(reply: &impl std::fmt::Debug) -> Self {
        Self::UnexpectedReply(format!("{reply:?}"))
    }

    /// Whether the peer answered that it does not implement the request.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Device(odyssey_protocol::v1::Error::Unsupported))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
