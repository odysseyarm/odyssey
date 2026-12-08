use odyssey_protocol_macros::protocol_type;

use super::{OtaCode, OtaImage};
use crate::List;
use crate::ota::{self, Code, Image};

/// Largest OTA data chunk an [`OtaData`] carries.
///
/// A data request has to fit one relayed transfer ([`MAX_RELAYED_TRANSFER`](super::MAX_RELAYED_TRANSFER))
/// with its worst-case framing: 23 bytes for the length, route, RPC header, command tags,
/// offset and data length. A 220-byte chunk preserves the 4-byte flash write alignment.
///
/// Since: Unreleased.
pub const MAX_OTA_DATA: usize = 220;

/// Arguments of [`OtaRequest::Begin`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtaBegin {
    /// Image the transfer targets.
    pub image: OtaImage,
    /// Image size in bytes.
    pub size: u32,
    /// CRC-32 of the whole image, see [`ota::crc32`].
    pub crc32: u32,
}

/// Arguments of [`OtaRequest::Data`].
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtaData {
    /// Must equal the bytes received so far.
    pub offset: u32,
    /// At most [`MAX_OTA_DATA`] bytes.
    pub data: List<u8, MAX_OTA_DATA>,
}

/// One step of the OTA transfer. Every step is answered with `Response::Ota`.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "a data chunk fills the variant; boxing needs an allocator the firmware lacks"
)]
pub enum OtaRequest {
    /// Reads the status without changing state.
    Query,
    /// Starts a transfer.
    Begin(OtaBegin),
    /// Next chunk of the transfer.
    Data(OtaData),
    /// Activates every fully received image on the next reset.
    Commit,
    /// Drops the transfer in progress and everything staged.
    Abort,
}

/// OTA state after a request.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OtaStatus {
    /// Result of the last request.
    pub error: OtaCode,
    /// 0 for a single update slot, 1 for bank A, 2 for bank B.
    pub app_slot: u8,
    /// Bitmask of `1 << OtaImage` code for images the device can receive.
    pub supported: u8,
    /// Same mask for images received and verified, awaiting commit.
    pub staged: u8,
    /// Image of the transfer in progress.
    pub receiving: Option<OtaImage>,
    /// Bytes of the transfer in progress already written; the next `Data` offset.
    pub offset: u32,
    /// Running application version.
    pub firmware_semver: [u32; 3],
    /// Release number of the running network core firmware, 0 when there is none.
    pub netcore_release: u16,
}

impl From<Code> for OtaCode {
    fn from(code: Code) -> Self {
        Self::from_code(u16::from(code as u8))
    }
}

impl From<Image> for OtaImage {
    fn from(image: Image) -> Self {
        Self::from_code(u16::from(image as u8))
    }
}

impl TryFrom<OtaImage> for Image {
    type Error = Code;

    fn try_from(image: OtaImage) -> Result<Self, Code> {
        match image {
            OtaImage::Application => Ok(Self::Application),
            OtaImage::NetCore => Ok(Self::NetCore),
            OtaImage::Unknown(_) => Err(Code::Image),
        }
    }
}

impl TryFrom<OtaCode> for Code {
    type Error = Self;

    fn try_from(code: OtaCode) -> Result<Self, Self::Error> {
        Ok(match code {
            OtaCode::Ok => Self::Ok,
            OtaCode::InvalidFrame => Self::InvalidFrame,
            OtaCode::Busy => Self::Busy,
            OtaCode::Unsupported => Self::Unsupported,
            OtaCode::Size => Self::Size,
            OtaCode::Offset => Self::Offset,
            OtaCode::Alignment => Self::Alignment,
            OtaCode::Flash => Self::Flash,
            OtaCode::Checksum => Self::Checksum,
            OtaCode::Image => Self::Image,
            OtaCode::State => Self::State,
            OtaCode::Unknown(_) => return Err(Self::InvalidFrame),
        })
    }
}

impl OtaRequest {
    /// The request as the receiver's byte codec takes it. Borrows the chunk.
    ///
    /// # Errors
    ///
    /// Returns [`Code::Image`] for an unknown image.
    pub fn as_request(&self) -> Result<ota::Request<'_>, Code> {
        Ok(match self {
            Self::Query => ota::Request::Query,
            Self::Begin(begin) => ota::Request::Begin {
                image: begin.image.try_into()?,
                size: begin.size,
                crc32: begin.crc32,
            },
            Self::Data(data) => ota::Request::Data {
                offset: data.offset,
                data: &data.data,
            },
            Self::Commit => ota::Request::Commit,
            Self::Abort => ota::Request::Abort,
        })
    }
}

impl From<ota::Status> for OtaStatus {
    fn from(status: ota::Status) -> Self {
        Self {
            error: status.error.into(),
            app_slot: status.app_slot,
            supported: status.supported,
            staged: status.staged,
            receiving: status.receiving.map(Into::into),
            offset: status.offset,
            firmware_semver: status.firmware_version,
            netcore_release: status.netcore_release,
        }
    }
}

impl TryFrom<OtaStatus> for ota::Status {
    type Error = Code;

    fn try_from(status: OtaStatus) -> Result<Self, Code> {
        Ok(Self {
            error: status.error.try_into()?,
            app_slot: status.app_slot,
            supported: status.supported,
            staged: status.staged,
            receiving: status.receiving.map(Image::try_from).transpose()?,
            offset: status.offset,
            firmware_version: status.firmware_semver,
            netcore_release: status.netcore_release,
        })
    }
}
