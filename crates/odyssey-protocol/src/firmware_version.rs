//! [`FirmwareVersion`], the firmware stamp a device reports in `Hello` and `ReadProp`, with its
//! text parser and formatter.

use core::fmt;
use core::str::FromStr;

use odyssey_protocol_macros::protocol_type;

/// Capacity in bytes of a firmware stamp in a text buffer.
///
/// Since: Unreleased.
pub const FIRMWARE_VERSION_LEN: usize = 52;

/// Version of a firmware component as it travels on the wire.
///
/// Release stamps are `X.Y.Z` (Stable) or `X.Y.Z-nightly.YYYYMMDD.tHHMMSS.g<12 lowercase hex>`
/// (Nightly). Development stamps are `X.Y.Z-dev+g<12 lowercase hex>[.dirty]`, or `X.Y.Z-dev`
/// when the source revision is unavailable. [`Self::Unknown`] means the sender has no
/// reading. Postcard encodes `1.2.3` in 4 bytes and the widest Nightly in 32 bytes.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FirmwareVersion {
    /// The sender has no readable version.
    #[default]
    Unknown,
    /// A plain `X.Y.Z` release.
    Stable {
        /// `[major, minor, patch]`.
        core: [u32; 3],
    },
    /// A build stamped with the next patch, its commit time, and its hash.
    Nightly {
        /// `[major, minor, patch]`.
        core: [u32; 3],
        /// UTC build date as `YYYYMMDD`.
        date: u32,
        /// UTC build time as `HHMMSS`.
        time: u32,
        /// First 12 hex digits of the source commit as raw bytes.
        commit: [u8; 6],
    },
    /// A local development build.
    Dev {
        /// `[major, minor, patch]`.
        core: [u32; 3],
        /// The source commit, or `None` for a plain `-dev` stamp.
        commit: Option<[u8; 6]>,
        /// The source tree had uncommitted changes.
        dirty: bool,
    },
}

/// The text is neither a Stable, Nightly, nor Dev Odyssey firmware stamp.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseFirmwareVersionError;

impl fmt::Display for ParseFirmwareVersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an Odyssey firmware version")
    }
}

impl core::error::Error for ParseFirmwareVersionError {}

impl FirmwareVersion {
    /// Returns `self`, or `None` if the sender reported no version.
    #[must_use]
    pub fn known(self) -> Option<Self> {
        (self != Self::Unknown).then_some(self)
    }

    /// Returns `[major, minor, patch]`, or zeros for [`Self::Unknown`].
    #[must_use]
    pub fn core(&self) -> [u32; 3] {
        match self {
            Self::Unknown => [0; 3],
            Self::Stable { core } | Self::Nightly { core, .. } | Self::Dev { core, .. } => *core,
        }
    }
}

impl FromStr for FirmwareVersion {
    type Err = ParseFirmwareVersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (core_text, stamp) = match text.split_once('-') {
            Some((core, stamp)) => (core, Some(stamp)),
            None => (text, None),
        };
        let mut parts = core_text.split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ParseFirmwareVersionError);
        };
        let core = [number(major)?, number(minor)?, number(patch)?];
        match stamp {
            None => Ok(Self::Stable { core }),
            Some(stamp) if stamp.starts_with("dev") => dev_stamp(core, stamp),
            Some(stamp) => nightly_stamp(core, stamp),
        }
    }
}

impl fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => Ok(()),
            Self::Stable {
                core: [major, minor, patch],
            } => write!(f, "{major}.{minor}.{patch}"),
            Self::Nightly {
                core: [major, minor, patch],
                date,
                time,
                commit,
            } => {
                write!(f, "{major}.{minor}.{patch}-nightly.{date:08}.t{time:06}.g")?;
                write_commit(f, *commit)
            }
            Self::Dev {
                core: [major, minor, patch],
                commit,
                dirty,
            } => {
                write!(f, "{major}.{minor}.{patch}-dev")?;
                if let Some(commit) = commit {
                    f.write_str("+g")?;
                    write_commit(f, *commit)?;
                }
                if *dirty {
                    f.write_str(".dirty")?;
                }
                Ok(())
            }
        }
    }
}

/// A `SemVer` numeric component: decimal digits without a leading zero.
fn number(text: &str) -> Result<u32, ParseFirmwareVersionError> {
    if text.len() > 1 && text.starts_with('0') {
        return Err(ParseFirmwareVersionError);
    }
    digits(text, 1..=10).ok_or(ParseFirmwareVersionError)
}

/// `text` as a number when it is ASCII digits and its length lies in `len`.
fn digits(text: &str, len: impl core::ops::RangeBounds<usize>) -> Option<u32> {
    if !len.contains(&text.len()) || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `dev` or `dev+g<12 lowercase hex>[.dirty]`, the part after `X.Y.Z-`.
fn dev_stamp(core: [u32; 3], text: &str) -> Result<FirmwareVersion, ParseFirmwareVersionError> {
    let stamp = text.strip_prefix("dev").ok_or(ParseFirmwareVersionError)?;
    let (stamp, dirty) = stamp
        .strip_suffix(".dirty")
        .map_or((stamp, false), |stamp| (stamp, true));
    if dirty && stamp.is_empty() {
        return Err(ParseFirmwareVersionError);
    }
    let commit = if stamp.is_empty() {
        None
    } else {
        let hex = stamp.strip_prefix("+g").ok_or(ParseFirmwareVersionError)?;
        Some(commit_bytes(hex).ok_or(ParseFirmwareVersionError)?)
    };
    Ok(FirmwareVersion::Dev {
        core,
        commit,
        dirty,
    })
}

fn write_commit(f: &mut fmt::Formatter<'_>, commit: [u8; 6]) -> fmt::Result {
    for byte in commit {
        write!(f, "{byte:02x}")?;
    }
    Ok(())
}

/// `nightly.YYYYMMDD.tHHMMSS.g<12 lowercase hex>`, the part after `X.Y.Z-`.
fn nightly_stamp(core: [u32; 3], text: &str) -> Result<FirmwareVersion, ParseFirmwareVersionError> {
    let mut parts = text.split('.');
    let (Some("nightly"), Some(date), Some(time), Some(commit), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(ParseFirmwareVersionError);
    };
    let date = digits(date, 8..=8);
    let time = time.strip_prefix('t').and_then(|time| digits(time, 6..=6));
    let commit = commit.strip_prefix('g').and_then(commit_bytes);
    let (Some(date), Some(time), Some(commit)) = (date, time, commit) else {
        return Err(ParseFirmwareVersionError);
    };
    Ok(FirmwareVersion::Nightly {
        core,
        date,
        time,
        commit,
    })
}

/// 12 lowercase hex digits as 6 bytes. Uppercase is refused so [`fmt::Display`]
/// reproduces the input.
fn commit_bytes(hex: &str) -> Option<[u8; 6]> {
    if hex.len() != 12 {
        return None;
    }
    let mut commit = [0; 6];
    for (byte, [high, low]) in commit.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(commit)
}

fn nibble(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::string::ToString as _;

    use super::FirmwareVersion;

    fn version(text: &str) -> FirmwareVersion {
        text.parse()
            .unwrap_or_else(|error| panic!("{text:?} must parse: {error}"))
    }

    #[test]
    fn every_stamp_form_round_trips_as_text() {
        for text in [
            "0.0.0",
            "1.2.3",
            "4294967295.0.1",
            "1.2.4-nightly.20261111.t201500.gabcdef012345",
            "1.2.4-nightly.20261111.t020000.g000000000001",
            "1.2.3-dev+gabcdef012345",
            "1.2.3-dev+gabcdef012345.dirty",
            "1.2.3-dev",
        ] {
            assert_eq!(version(text).to_string(), text);
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn wire_identity_preserves_unknown_patch_and_build_metadata() {
        for identity in [
            FirmwareVersion::Unknown,
            version("0.0.0"),
            version("0.0.6"),
            version("0.0.6-dev+g000000000001.dirty"),
            version("0.0.6-nightly.20261111.t020000.gabcdef012345"),
        ] {
            let mut buf = [0; 32];
            let bytes = postcard::to_slice(&identity, &mut buf).unwrap();
            assert_eq!(postcard::from_bytes::<FirmwareVersion>(bytes), Ok(identity));
        }
    }

    #[test]
    fn unreported_version_is_unknown_and_prints_nothing() {
        assert_eq!(FirmwareVersion::default().known(), None);
        assert_eq!(FirmwareVersion::Unknown.to_string(), "");
        assert_eq!(version("0.0.0").known(), Some(version("0.0.0")));
    }

    #[test]
    fn other_text_is_refused() {
        for text in [
            "",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "01.2.3",
            "1.2.-3",
            "4294967296.0.0",
            "1.2.3+build",
            "1.2.3-nightly",
            "1.2.3-nightly.1",
            "1.2.3-rc.1",
            "1.2.3-nightly.2026111.t201500.gabcdef012345",
            "1.2.3-nightly.20261111.201500.gabcdef012345",
            "1.2.3-nightly.20261111.t20150.gabcdef012345",
            "1.2.3-nightly.20261111.t201500.gabcdef01234",
            "1.2.3-nightly.20261111.t201500.gABCDEF012345",
            "1.2.3-dev+gABCDEF012345",
            "1.2.3-dev+gabcdef01234",
            "1.2.3-dev+gabcdef012345.extra",
            "1.2.3-dev+",
            "1.2.3-dev.dirty",
        ] {
            assert!(text.parse::<FirmwareVersion>().is_err(), "{text:?}");
        }
    }
}
