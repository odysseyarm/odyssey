//! Recorded device sessions.
//!
//! A recording is a header, the postcard-encoded [`GeneralSettings`] of the unit, and then
//! `(timestamp, report)` records until the end of the file. The header is [`MAGIC`], the
//! [`DEVICE_PROTOCOL`] and the [`DATA_SCHEMA_HASH`] of the build that wrote it, so a build whose
//! report layout differs refuses the file instead of decoding garbage. Each record is the arrival
//! time as a little-endian `u128` in Unix milliseconds followed by one protocol-1 [`UnitMsg`]
//! report framed by [`odyssey_protocol::v1::frame`].

use std::path::Path;
use std::{fs, io};

use odyssey_protocol::v1::frame::{Item, Reader, WriteError, Writer};
use odyssey_protocol::v1::{Channel, MAX_MESSAGE, UnitMsg};
use odyssey_protocol::{DATA_SCHEMA_HASH, DEVICE_PROTOCOL};
use odyssey_usb::device::GeneralSettings;
use postcard::take_from_bytes;

/// First bytes of every recording.
pub const MAGIC: [u8; 8] = *b"ODYREC\0\x01";

const TIMESTAMP_LEN: usize = size_of::<u128>();
const PROTOCOL_LEN: usize = size_of::<[u16; 3]>();
const HEADER_LEN: usize = MAGIC.len() + PROTOCOL_LEN + DATA_SCHEMA_HASH.len();
/// Two length-prefix bytes cover any message up to [`MAX_MESSAGE`].
const RECORD_BUFFER: usize = MAX_MESSAGE + 2;

/// Why a recording could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The file could not be read.
    #[error("reading the recording failed")]
    Io(#[from] io::Error),
    /// The file does not start with [`MAGIC`]: it is not a recording, or an old one.
    #[error("not a recording of this format: the header magic is missing")]
    MissingMagic,
    /// The recording was made by a build speaking another protocol version.
    #[error("the recording is protocol {found:?}, this build reads {expected:?}")]
    ProtocolMismatch {
        /// Protocol in the header.
        found: [u16; 3],
        /// [`DEVICE_PROTOCOL`].
        expected: [u16; 3],
    },
    /// The recording was made by a build whose report schema differs.
    #[error("the recording has data schema {found:02x?}, this build reads {expected:02x?}")]
    SchemaMismatch {
        /// Hash in the header.
        found: [u8; 8],
        /// [`DATA_SCHEMA_HASH`].
        expected: [u8; 8],
    },
    /// The settings do not encode or decode.
    #[error("recording settings: {0}")]
    Settings(postcard::Error),
    /// The file ends inside a record.
    #[error("the recording ends inside a record")]
    Truncated,
    /// A record is not one readable report.
    #[error("a record is not a readable report")]
    Malformed,
    /// A report does not fit one frame.
    #[error("report does not fit a frame: {0}")]
    Frame(WriteError),
}

/// A recording read back: the unit's settings and every timestamped report.
pub type Recording = (GeneralSettings, Vec<(u128, UnitMsg)>);

/// Serializes a recording: header, settings, then every timestamped report.
///
/// # Errors
/// Fails when the settings do not encode, or a report exceeds one frame.
pub fn encode_recording(
    settings: &GeneralSettings,
    reports: &[(u128, UnitMsg)],
) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::with_capacity(HEADER_LEN);
    bytes.extend_from_slice(&MAGIC);
    for part in DEVICE_PROTOCOL {
        bytes.extend_from_slice(&part.to_le_bytes());
    }
    bytes.extend_from_slice(&DATA_SCHEMA_HASH);
    bytes = postcard::to_extend(settings, bytes).map_err(Error::Settings)?;
    for (timestamp, report) in reports {
        let mut buf = [0; RECORD_BUFFER];
        let mut writer = Writer::new(&mut buf, RECORD_BUFFER);
        writer.push(report).map_err(Error::Frame)?;
        bytes.extend_from_slice(&timestamp.to_le_bytes());
        bytes.extend_from_slice(writer.finish());
    }
    Ok(bytes)
}

/// Decodes a whole recording.
///
/// # Errors
/// [`Error::MissingMagic`], [`Error::ProtocolMismatch`] and [`Error::SchemaMismatch`] for a
/// header this build does not read; [`Error::Settings`], [`Error::Truncated`] or
/// [`Error::Malformed`] for a damaged body.
pub fn decode_recording(data: &[u8]) -> Result<Recording, Error> {
    let data = data.strip_prefix(&MAGIC).ok_or(Error::MissingMagic)?;
    let (protocol, data) = data
        .split_first_chunk::<PROTOCOL_LEN>()
        .ok_or(Error::Truncated)?;
    let found = [0, 2, 4].map(|at| u16::from_le_bytes([protocol[at], protocol[at + 1]]));
    // Protocol 0.7.1 adds discovery without changing recorded settings or reports.
    if found != DEVICE_PROTOCOL && (found, DEVICE_PROTOCOL) != ([0, 7, 0], [0, 7, 1]) {
        return Err(Error::ProtocolMismatch {
            found,
            expected: DEVICE_PROTOCOL,
        });
    }
    let (hash, data) = data
        .split_first_chunk::<{ DATA_SCHEMA_HASH.len() }>()
        .ok_or(Error::Truncated)?;
    if *hash != DATA_SCHEMA_HASH {
        return Err(Error::SchemaMismatch {
            found: *hash,
            expected: DATA_SCHEMA_HASH,
        });
    }

    let (settings, mut bytes) =
        take_from_bytes::<GeneralSettings>(data).map_err(Error::Settings)?;
    let mut reports = Vec::new();
    while !bytes.is_empty() {
        let (timestamp, after_timestamp) = bytes
            .split_first_chunk::<TIMESTAMP_LEN>()
            .ok_or(Error::Truncated)?;
        let (length, after_length) =
            take_from_bytes::<u16>(after_timestamp).map_err(|_unreadable| Error::Truncated)?;
        let frame_len = after_timestamp.len() - after_length.len() + usize::from(length);
        let frame = after_timestamp.get(..frame_len).ok_or(Error::Truncated)?;
        let mut items = Reader::<UnitMsg>::new(Channel::Data, frame);
        let (Some(Item::Message(report)), None) = (items.next(), items.next()) else {
            return Err(Error::Malformed);
        };
        reports.push((u128::from_le_bytes(*timestamp), report));
        bytes = &after_timestamp[frame_len..];
    }
    Ok((settings, reports))
}

/// Reads a recording file.
///
/// # Errors
/// [`Error::Io`] when the file cannot be read, otherwise as [`decode_recording`].
pub fn read_file(path: &Path) -> Result<Recording, Error> {
    decode_recording(&fs::read(path)?)
}

#[cfg(test)]
mod tests {
    use nalgebra::Vector3;
    use odyssey_protocol::{AccelReport, ImpactReport};

    use super::*;

    fn settings() -> GeneralSettings {
        GeneralSettings {
            impact_threshold: 7,
            suppress_ms: 11,
            ..GeneralSettings::default()
        }
    }

    fn reports() -> Vec<(u128, UnitMsg)> {
        vec![
            (
                u128::MAX,
                UnitMsg::AccelReport(AccelReport {
                    timestamp: 5,
                    accel: Vector3::new(1.0, 2.0, 3.0),
                    gyro: Vector3::new(4.0, 5.0, 6.0),
                    duration_us: 5,
                }),
            ),
            (0, UnitMsg::ImpactReport(ImpactReport { timestamp: 9 })),
        ]
    }

    #[test]
    fn recording_round_trips() {
        let bytes = encode_recording(&settings(), &reports()).unwrap();
        let (read_settings, read_reports) = decode_recording(&bytes).unwrap();
        assert_eq!(
            postcard::to_stdvec(&read_settings).unwrap(),
            postcard::to_stdvec(&settings()).unwrap()
        );
        match read_reports.as_slice() {
            [
                (u128::MAX, UnitMsg::AccelReport(accel)),
                (0, UnitMsg::ImpactReport(ImpactReport { timestamp: 9 })),
            ] => {
                assert_eq!(accel.timestamp, 5);
                assert_eq!(accel.accel, Vector3::new(1.0, 2.0, 3.0));
                assert_eq!(accel.gyro, Vector3::new(4.0, 5.0, 6.0));
            }
            other => panic!("unexpected reports: {other:?}"),
        }
    }

    #[test]
    fn missing_magic_is_rejected() {
        let bytes = encode_recording(&settings(), &reports()).unwrap();
        let headerless = &bytes[MAGIC.len()..];
        assert!(matches!(
            decode_recording(headerless),
            Err(Error::MissingMagic)
        ));
        assert!(matches!(decode_recording(&[]), Err(Error::MissingMagic)));
    }

    #[test]
    fn discovery_does_not_invalidate_recordings() {
        let mut bytes = encode_recording(&settings(), &reports()).unwrap();
        bytes[MAGIC.len()..MAGIC.len() + PROTOCOL_LEN].copy_from_slice(&[0, 0, 7, 0, 0, 0]);
        let (_, decoded) = decode_recording(&bytes).unwrap();
        assert!(matches!(
            decoded[1],
            (0, UnitMsg::ImpactReport(ImpactReport { timestamp: 9 }))
        ));
        bytes[MAGIC.len() + PROTOCOL_LEN] ^= 1;
        assert!(matches!(
            decode_recording(&bytes),
            Err(Error::SchemaMismatch { .. })
        ));
    }

    #[test]
    fn protocol_mismatch_is_rejected() {
        let mut bytes = encode_recording(&settings(), &reports()).unwrap();
        bytes[MAGIC.len()] ^= 1;
        let Err(Error::ProtocolMismatch { found, expected }) = decode_recording(&bytes) else {
            panic!("expected a protocol mismatch");
        };
        assert_eq!(expected, DEVICE_PROTOCOL);
        assert_ne!(found, DEVICE_PROTOCOL);
    }

    #[test]
    fn schema_hash_mismatch_is_rejected() {
        let mut bytes = encode_recording(&settings(), &reports()).unwrap();
        bytes[MAGIC.len() + PROTOCOL_LEN] ^= 1;
        let Err(Error::SchemaMismatch { found, expected }) = decode_recording(&bytes) else {
            panic!("expected a schema mismatch");
        };
        assert_eq!(expected, DATA_SCHEMA_HASH);
        assert_ne!(found, DATA_SCHEMA_HASH);
    }

    #[test]
    fn truncated_record_is_rejected() {
        let bytes = encode_recording(&settings(), &reports()).unwrap();
        for cut in 1..=TIMESTAMP_LEN + 2 {
            assert!(
                matches!(
                    decode_recording(&bytes[..bytes.len() - cut]),
                    Err(Error::Truncated | Error::Malformed)
                ),
                "cut {cut}"
            );
        }
    }
}
