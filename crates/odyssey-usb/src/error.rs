use std::time::Duration;

use nusb::ErrorKind;
use odyssey_protocol::v1::PairingError;
use odyssey_protocol::v1::frame::WriteError;

use crate::device::StreamKind;

/// Why the system doesn't let us use a device that is plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// The user may not open the device. Only Linux asks for a permission.
    #[error("no permission to open the USB device")]
    NoPermission,
    #[error("another program uses the USB device")]
    InUse,
}

impl Refusal {
    /// Returns the reason, or `None` if opening the device failed for another one.
    #[must_use]
    pub fn of(error: &nusb::Error) -> Option<Self> {
        Self::from_codes(error.kind(), error.os_error(), cfg!(windows))
    }

    fn from_codes(kind: ErrorKind, os_error: Option<u32>, windows: bool) -> Option<Self> {
        /// All that Windows says about a device that another program has open.
        const ERROR_ACCESS_DENIED: u32 = 5;

        match kind {
            ErrorKind::PermissionDenied => Some(Self::NoPermission),
            ErrorKind::Busy => Some(Self::InUse),
            _ if windows && os_error == Some(ERROR_ACCESS_DENIED) => Some(Self::InUse),
            _ => None,
        }
    }
}

/// Everything that can go wrong talking to a vision module or a dongle.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The device is there, but the system doesn't let us use it.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// Opening the device or claiming one of its interfaces failed for another reason.
    #[error("opening the USB device failed")]
    Open(#[source] nusb::Error),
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
    /// Every request id is waiting on a reply, or the link has no room for another message.
    /// Transient.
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
    /// The dongle that reaches the unit only speaks older wire protocols. The unit itself is fine.
    #[error("the unit's dongle has firmware with an unsupported older wire protocol; update it")]
    DongleUpdateRequired,
    /// The peer's minimum wire-protocol version exceeds the maximum supported by this build.
    #[error("firmware requires a newer Odyssey Desktop")]
    DesktopUpdateRequired,
    /// The unit reached over Bluetooth or a dongle does not answer the wire-protocol `Hello`.
    /// It can only be updated over USB.
    #[error("the unit does not answer the wire-protocol Hello; connect it over USB to update")]
    ConnectOverUsb,
}

impl From<nusb::Error> for Error {
    fn from(error: nusb::Error) -> Self {
        Refusal::of(&error).map_or(Self::Open(error), Self::Refused)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_permission_and_a_busy_device_are_told_apart() {
        use ErrorKind::{Busy, Disconnected, Other, PermissionDenied};

        for (kind, os_error, windows, expected) in [
            (
                PermissionDenied,
                Some(13),
                false,
                Some(Refusal::NoPermission),
            ),
            (Busy, Some(16), false, Some(Refusal::InUse)),
            (Busy, None, true, Some(Refusal::InUse)),
            (Other, Some(5), true, Some(Refusal::InUse)),
            // The same number is an input/output error on Linux.
            (Other, Some(5), false, None),
            (Other, Some(31), true, None),
            (Disconnected, Some(2), false, None),
        ] {
            let refusal = Refusal::from_codes(kind, os_error, windows);
            assert_eq!(refusal, expected, "{kind:?} {os_error:?} windows={windows}");
        }
    }
}
