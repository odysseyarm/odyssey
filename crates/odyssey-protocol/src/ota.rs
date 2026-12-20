//! Wire format of the radio OTA protocol: request frames, the status reply, and the CRC-32 that
//! guards each staged image.
//!
//! The device side is `Receiver` in `firmware/better-ota/src/receiver.rs`. The host side is
//! `crates/odyssey-hub-server/src/firmware/ota.rs`. Both only see byte frames, so the same codec
//! serves every transport. `firmware/better-ota/src/lib.rs` describes the whole flow.
//!
//! Every request gets a [`Status`] back. Requests are one frame of at most [`MAX_FRAME`] bytes:
//!
//! | Byte 0 | Request          | Remaining bytes (little endian)           | Frame length |
//! |--------|------------------|-------------------------------------------|--------------|
//! | 0      | [`Request::Query`]  | none                                   | 1            |
//! | 1      | [`Request::Begin`]  | image `u8`, size `u32`, CRC-32 `u32`   | 10           |
//! | 2      | [`Request::Data`]   | offset `u32`, then image bytes         | 6 to 245     |
//! | 3      | [`Request::Commit`] | none                                   | 1            |
//! | 4      | [`Request::Abort`]  | none                                   | 1            |
//! | 5      | [`Request::Confirm`] | none                                  | 1            |
//!
//! The status reply is [`STATUS_LEN`] bytes. See [`Status::encode`] for the layout.
//!
//! Since: Unreleased.

pub mod nrf_dfu;

/// Largest request frame: one opcode byte, a 4-byte offset and up to 240 data bytes.
///
/// A marker board takes one frame per GATT write, so this limit applies only to the frame
/// codec. The control channel carries chunks of at most [`crate::v1::MAX_OTA_DATA`].
///
/// Since: Unreleased.
pub const MAX_FRAME: usize = 245;
/// Length of an encoded [`Status`].
///
/// Since: Unreleased.
pub const STATUS_LEN: usize = 9;

/// Image a transfer targets.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Image {
    /// Application firmware. The device writes it to the slot it is not running from.
    Application = 0,
    /// The nRF5340 network core firmware.
    NetCore = 1,
    /// The device's updatable bootloader (stage2 on ATS Lite).
    Bootloader = 2,
}

impl Image {
    /// Returns the bit that represents this image in [`Status::supported`] and [`Status::staged`].
    ///
    /// Since: Unreleased.
    pub const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// Result code in a [`Status`]. It is also the error type of the request codec and the receiver.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Code {
    /// The last request succeeded.
    Ok = 0,
    /// The frame is malformed.
    InvalidFrame = 1,
    /// A transfer or staged image already exists for this request.
    Busy = 2,
    /// The device cannot take this image or operation.
    Unsupported = 3,
    /// A length is out of range for the frame, the image or the flash slot.
    Size = 4,
    /// A data frame does not start where the previous one ended.
    Offset = 5,
    /// A data frame breaks the 4-byte flash write alignment.
    Alignment = 6,
    /// A flash read, write, erase or commit failed. The receiver drops its staged state.
    Flash = 7,
    /// The staged image does not match the CRC-32 from `Begin`. The receiver drops its staged
    /// state.
    Checksum = 8,
    /// The staged image failed the target's validity check (reset and stack vectors). The
    /// receiver drops its staged state. The codec also returns this for an unknown image byte.
    Image = 9,
    /// The request is not valid in the receiver's current state.
    State = 10,
    /// The application has not confirmed its boot yet, so it stages nothing. The bootloader still
    /// treats the running images as on trial. Ask again after the application has started.
    Starting = 11,
    /// The application started, but its motion sensor did not initialize, so it stages nothing.
    /// A trial boot rolls back shortly after this response.
    SensorFailed = 12,
    /// Local checks passed. The host must verify the trial identity and send `Confirm`.
    AwaitingConfirmation = 13,
}
impl core::fmt::Display for Code {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "OTA error {}", *self as u8)
    }
}

impl core::error::Error for Code {}

const OP_QUERY: u8 = 0;
/// The encoded [`Request::Query`] frame.
pub const QUERY_FRAME: [u8; 1] = [OP_QUERY];
const OP_BEGIN: u8 = 1;
const OP_DATA: u8 = 2;
const OP_COMMIT: u8 = 3;
const OP_ABORT: u8 = 4;
const OP_CONFIRM: u8 = 5;
const BEGIN_LEN: usize = 10;
pub(crate) const DATA_HEADER_LEN: usize = 5;

/// One request from the host.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Request<'a> {
    /// Reads the status without changing state. Clears the last error code.
    Query,
    /// Starts a transfer of `size` bytes whose CRC-32 is `crc32`.
    Begin { image: Image, size: u32, crc32: u32 },
    /// Sends the next chunk of the transfer. `offset` must equal the bytes received so far.
    Data { offset: u32, data: &'a [u8] },
    /// Activates every fully received image on the next reset.
    Commit,
    /// Drops the transfer in progress and everything staged.
    Abort,
    /// Approves the running application trial after a successful reconnect.
    Confirm,
}
impl<'a> Request<'a> {
    /// Decodes one request frame.
    ///
    /// # Errors
    ///
    /// Returns [`Code::Image`] if the image byte is unknown, [`Code::Size`] if a data
    /// frame is longer than [`MAX_FRAME`], or [`Code::InvalidFrame`] if the frame is
    /// malformed in any other way.
    ///
    /// Since: Unreleased.
    pub fn decode(frame: &'a [u8]) -> Result<Self, Code> {
        match frame.first() {
            Some(&OP_QUERY) if frame.len() == 1 => Ok(Self::Query),
            Some(&OP_BEGIN) if frame.len() == BEGIN_LEN => Ok(Self::Begin {
                image: image_from_byte(frame[1])?,
                size: le_u32(&frame[2..6])?,
                crc32: le_u32(&frame[6..10])?,
            }),
            Some(&OP_DATA) if (DATA_HEADER_LEN + 1..=MAX_FRAME).contains(&frame.len()) => {
                Ok(Self::Data {
                    offset: le_u32(&frame[1..DATA_HEADER_LEN])?,
                    data: &frame[DATA_HEADER_LEN..],
                })
            }
            Some(&OP_COMMIT) if frame.len() == 1 => Ok(Self::Commit),
            Some(&OP_ABORT) if frame.len() == 1 => Ok(Self::Abort),
            Some(&OP_CONFIRM) if frame.len() == 1 => Ok(Self::Confirm),
            // A data frame with no payload is malformed. A longer one only exceeds `MAX_FRAME`.
            Some(&OP_DATA) if frame.len() <= DATA_HEADER_LEN => Err(Code::InvalidFrame),
            Some(&OP_DATA) => Err(Code::Size),
            _ => Err(Code::InvalidFrame),
        }
    }

    /// Encodes the request into `output` and returns the frame length.
    ///
    /// # Errors
    ///
    /// Returns [`Code::Size`] if `output` is too short or a data frame is empty
    /// or over [`MAX_FRAME`].
    ///
    /// Since: Unreleased.
    pub fn encode(&self, output: &mut [u8]) -> Result<usize, Code> {
        let length = match self {
            Self::Query | Self::Commit | Self::Abort | Self::Confirm => 1,
            Self::Begin { .. } => BEGIN_LEN,
            Self::Data { data, .. }
                if !data.is_empty() && data.len() <= MAX_FRAME - DATA_HEADER_LEN =>
            {
                DATA_HEADER_LEN + data.len()
            }
            Self::Data { .. } => return Err(Code::Size),
        };
        if output.len() < length {
            return Err(Code::Size);
        }
        match self {
            Self::Query => output[0] = OP_QUERY,
            Self::Begin { image, size, crc32 } => {
                output[0] = OP_BEGIN;
                output[1] = *image as u8;
                output[2..6].copy_from_slice(&size.to_le_bytes());
                output[6..BEGIN_LEN].copy_from_slice(&crc32.to_le_bytes());
            }
            Self::Data { offset, data } => {
                output[0] = OP_DATA;
                output[1..DATA_HEADER_LEN].copy_from_slice(&offset.to_le_bytes());
                output[DATA_HEADER_LEN..length].copy_from_slice(data);
            }
            Self::Commit => output[0] = OP_COMMIT,
            Self::Abort => output[0] = OP_ABORT,
            Self::Confirm => output[0] = OP_CONFIRM,
        }
        Ok(length)
    }
}

/// Device state reported after every request.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    /// Result of the last request. Cleared by the next successful request.
    pub error: Code,
    /// Application slot that an update would be written to: 0 for a device with a single update
    /// slot (marker board), 1 for bank A, or 2 for bank B. The host picks the matching manifest
    /// image.
    pub app_slot: u8,
    /// Bitmask of [`Image::bit`] for the images the device can receive.
    pub supported: u8,
    /// Bitmask of [`Image::bit`] for images that are fully received and verified and are waiting
    /// for `Commit`.
    pub staged: u8,
    /// Image of the transfer in progress.
    pub receiving: Option<Image>,
    /// Number of bytes of the transfer in progress already written. This is the offset of the
    /// next `Data` frame.
    pub offset: u32,
}

impl Status {
    /// Encodes the status into [`STATUS_LEN`] bytes.
    ///
    /// | Byte | Field |
    /// |------|-------|
    /// | 0 | OTA revision ([`crate::OTA_PROTOCOL_REVISION`]) |
    /// | 1 | [`Status::error`] code |
    /// | 2 | [`Status::app_slot`] |
    /// | 3 | [`Status::supported`] in bits 0 to 2, [`Status::staged`] in bits 3 to 5 |
    /// | 4 | [`Status::receiving`]: 0 none, 1 application, 2 network core, 3 bootloader |
    /// | 5 to 8 | [`Status::offset`], little endian |
    ///
    /// The status does not name the running firmware or network core. Both identify themselves in
    /// `Hello`, which the host reads on every reconnect.
    ///
    /// Since: Unreleased.
    pub fn encode(self) -> [u8; STATUS_LEN] {
        let receiving = match self.receiving {
            None => 0,
            Some(Image::Application) => 1,
            Some(Image::NetCore) => 2,
            Some(Image::Bootloader) => 3,
        };
        let mut output = [0; STATUS_LEN];
        output[0] = crate::OTA_PROTOCOL_REVISION;
        output[1] = self.error as u8;
        output[2] = self.app_slot;
        output[3] = (self.supported & 7) | ((self.staged & 7) << 3);
        output[4] = receiving;
        output[5..9].copy_from_slice(&self.offset.to_le_bytes());
        output
    }

    /// Decodes a status report.
    ///
    /// # Errors
    ///
    /// Returns [`Code::InvalidFrame`] if the length, version, slot, flags, or
    /// error code is invalid.
    ///
    /// Since: Unreleased.
    pub fn decode(input: &[u8]) -> Result<Self, Code> {
        if input.len() != STATUS_LEN || input[0] != crate::OTA_PROTOCOL_REVISION {
            return Err(Code::InvalidFrame);
        }
        let error = code_from_byte(input[1]).ok_or(Code::InvalidFrame)?;
        let flags = input[3];
        let receiving = match input[4] {
            0 => None,
            1 => Some(Image::Application),
            2 => Some(Image::NetCore),
            3 => Some(Image::Bootloader),
            _ => return Err(Code::InvalidFrame),
        };
        if input[2] > 2 || flags & 0xc0 != 0 {
            return Err(Code::InvalidFrame);
        }
        Ok(Self {
            error,
            app_slot: input[2],
            supported: flags & 7,
            staged: (flags >> 3) & 7,
            receiving,
            offset: le_u32(&input[5..9])?,
        })
    }
}

fn image_from_byte(value: u8) -> Result<Image, Code> {
    match value {
        0 => Ok(Image::Application),
        1 => Ok(Image::NetCore),
        2 => Ok(Image::Bootloader),
        _ => Err(Code::Image),
    }
}

fn le_u32(bytes: &[u8]) -> Result<u32, Code> {
    bytes
        .try_into()
        .map(u32::from_le_bytes)
        .or(Err(Code::InvalidFrame))
}

fn code_from_byte(value: u8) -> Option<Code> {
    Some(match value {
        0 => Code::Ok,
        1 => Code::InvalidFrame,
        2 => Code::Busy,
        3 => Code::Unsupported,
        4 => Code::Size,
        5 => Code::Offset,
        6 => Code::Alignment,
        7 => Code::Flash,
        8 => Code::Checksum,
        9 => Code::Image,
        10 => Code::State,
        11 => Code::Starting,
        12 => Code::SensorFailed,
        13 => Code::AwaitingConfirmation,
        _ => return None,
    })
}

/// Returns the CRC-32/ISO-HDLC (the zlib and Ethernet CRC) of `bytes`.
///
/// Since: Unreleased.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(bytes);
    crc.finish()
}

/// An incremental [`crc32`] that takes its input in pieces.
///
/// It works bit by bit, so firmware needs no lookup table.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug)]
pub struct Crc32(u32);

impl Crc32 {
    /// Creates a CRC that has no bytes written yet.
    ///
    /// Since: Unreleased.
    pub const fn new() -> Self {
        Self(!0)
    }

    /// Continues an image from the CRC-32 reported by Select.
    ///
    /// Since: Unreleased.
    pub const fn from_crc(finished_crc: u32) -> Self {
        Self(!finished_crc)
    }

    /// Writes `bytes` into this CRC.
    ///
    /// Since: Unreleased.
    pub fn update(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u32::from(*byte);
            for _ in 0..8 {
                // Reflected form of the polynomial 0x04c1_1db7.
                self.0 = (self.0 >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(self.0 & 1)));
            }
        }
    }
    /// Returns the CRC-32 of the bytes written so far.
    ///
    /// Since: Unreleased.
    pub const fn finish(self) -> u32 {
        !self.0
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{Code, Crc32, Image, Request, Status, crc32};

    #[test]
    fn crc32_matches_ieee_vector_and_streaming_updates() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        let mut crc = Crc32::new();
        crc.update(b"1234");
        let mut crc = Crc32::from_crc(crc.finish());
        crc.update(b"56789");
        assert_eq!(crc.finish(), crc32(b"123456789"));
    }

    #[test]
    fn request_codec_enforces_exact_lengths_and_frame_bounds() {
        let begin = Request::Begin {
            image: Image::Bootloader,
            size: 0x1234_5678,
            crc32: 0x90ab_cdef,
        };
        let mut frame = [0; super::MAX_FRAME];
        assert_eq!(begin.encode(&mut frame), Ok(10));
        assert_eq!(
            &frame[..10],
            &[1, 2, 0x78, 0x56, 0x34, 0x12, 0xef, 0xcd, 0xab, 0x90]
        );
        assert_eq!(Request::decode(&frame[..10]), Ok(begin));
        assert_eq!(Request::decode(&[0]), Ok(Request::Query));
        assert_eq!(Request::decode(&[0, 0]), Err(Code::InvalidFrame));
        assert_eq!(Request::decode(&[5]), Ok(Request::Confirm));
        assert_eq!(Request::decode(&[5, 0]), Err(Code::InvalidFrame));
        assert_eq!(
            Request::decode(&[1, 3, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(Code::Image)
        );
        assert_eq!(Request::decode(&[2, 0, 0, 0, 0]), Err(Code::InvalidFrame));
        assert_eq!(
            Request::decode(&[2, 0, 0, 0, 0, 1]),
            Ok(Request::Data {
                offset: 0,
                data: &[1]
            })
        );

        let data = [0x5a; super::MAX_FRAME - 5];
        let max = Request::Data {
            offset: 4,
            data: &data,
        };
        assert_eq!(max.encode(&mut frame), Ok(super::MAX_FRAME));
        assert_eq!(Request::decode(&frame), Ok(max));
        assert_eq!(max.encode(&mut [0; super::MAX_FRAME - 1]), Err(Code::Size));
        assert_eq!(
            Request::Data {
                offset: 0,
                data: &[]
            }
            .encode(&mut frame),
            Err(Code::Size)
        );
        assert_eq!(Request::decode(&[2; super::MAX_FRAME + 1]), Err(Code::Size));
        assert_eq!(Request::decode(&[9]), Err(Code::InvalidFrame));
    }

    #[test]
    fn status_codec_preserves_little_endian_fields_and_rejects_invalid_values() {
        let status = Status {
            error: Code::Checksum,
            app_slot: 2,
            supported: 7,
            staged: 5,
            receiving: Some(Image::Bootloader),
            offset: 0x1234_5678,
        };
        let bytes = status.encode();
        assert_eq!(
            bytes,
            [
                crate::OTA_PROTOCOL_REVISION,
                8,
                2,
                0x2f,
                3,
                0x78,
                0x56,
                0x34,
                0x12
            ]
        );
        assert_eq!(Status::decode(&bytes), Ok(status));

        let failed = Status {
            error: Code::SensorFailed,
            ..status
        };
        assert_eq!(Status::decode(&failed.encode()), Ok(failed));
        for (index, value) in [
            (1, 14),
            (2, 3),
            (3, 0x40 | 0x2f),
            (3, 0x80 | 0x2f),
            (4, 4),
            (4, 0xff),
        ] {
            let mut invalid = bytes;
            invalid[index] = value;
            assert_eq!(
                Status::decode(&invalid),
                Err(Code::InvalidFrame),
                "{index} {value}"
            );
        }
        for version in (0..=u8::MAX).filter(|v| *v != crate::OTA_PROTOCOL_REVISION) {
            let mut other = bytes;
            other[0] = version;
            assert_eq!(
                Status::decode(&other),
                Err(Code::InvalidFrame),
                "version {version}"
            );
        }
        assert_eq!(Status::decode(&bytes[..8]), Err(Code::InvalidFrame));
    }
}
