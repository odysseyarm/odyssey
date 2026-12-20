//! Version of the application firmware a device reports.
//!
//! Release stamps are `X.Y.Z` (Stable) or
//! `X.Y.Z-nightly.YYYYMMDD.tHHMMSS.g<12 lowercase hex>` (Nightly).
//! Development stamps are `X.Y.Z-dev+g<12 lowercase hex>[.dirty]`, or
//! `X.Y.Z-dev` when the source revision is unavailable. Dev is never Stable.
//! Display preserves source-unknown and dirty state. Parsing produces a
//! fixed-size [`FirmwareVersion`] for device identity and its C ABI representation.

use std::fmt;
use std::str::FromStr;

use odyssey_protocol::{FirmwareVersion as WireVersion, ParseFirmwareVersionError};

/// Release channel of installed application firmware.
///
/// Variants are ordered with local Dev versions before published Nightly and
/// Stable versions of the same numeric core.
#[repr(u8)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FirmwareChannel {
    /// The device reported no readable version. Every field of its
    /// [`FirmwareVersion`] is zero.
    #[default]
    Unknown = 0,
    /// A build stamped with `-nightly.<date>.t<time>.g<commit>`.
    Nightly = 1,
    /// A plain `X.Y.Z` release.
    Stable = 2,
    /// A local development build stamped with `-dev` and optional source commit.
    Dev = 3,
}

impl PartialOrd for FirmwareChannel {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FirmwareChannel {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let rank = |channel| match channel {
            Self::Unknown => 0,
            Self::Dev => 1,
            Self::Nightly => 2,
            Self::Stable => 3,
        };
        rank(*self).cmp(&rank(*other))
    }
}

/// A firmware version as the device reports it.
///
/// Total ordering compares the numeric core, channel, and build metadata.
/// Dev versions sort before Nightly and Stable at the same numeric core.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FirmwareVersion {
    /// `[major, minor, patch]`.
    pub core: [u32; 3],
    pub channel: FirmwareChannel,
    /// UTC build date as `YYYYMMDD`, 0 unless Nightly.
    pub date: u32,
    /// UTC build time as `HHMMSS`, 0 unless Nightly.
    pub time: u32,
    /// First 12 hex digits of source commit as raw bytes.
    pub commit: [u8; 6],
    /// False for a plain `-dev` stamp, which reports no source revision.
    pub source_known: bool,
    /// True when a Dev build's source tree had uncommitted changes.
    pub dirty: bool,
}

impl FirmwareVersion {
    /// Returns `self`, or `None` if the device reported no version.
    #[must_use]
    pub fn known(self) -> Option<Self> {
        (self.channel != FirmwareChannel::Unknown).then_some(self)
    }
}

impl From<WireVersion> for FirmwareVersion {
    fn from(version: WireVersion) -> Self {
        match version {
            WireVersion::Unknown => Self::default(),
            WireVersion::Stable { core } => Self {
                core,
                channel: FirmwareChannel::Stable,
                ..Self::default()
            },
            WireVersion::Nightly {
                core,
                date,
                time,
                commit,
            } => Self {
                core,
                channel: FirmwareChannel::Nightly,
                date,
                time,
                commit,
                ..Self::default()
            },
            WireVersion::Dev {
                core,
                commit,
                dirty,
            } => Self {
                core,
                channel: FirmwareChannel::Dev,
                commit: commit.unwrap_or_default(),
                source_known: commit.is_some(),
                dirty,
                ..Self::default()
            },
        }
    }
}

impl FromStr for FirmwareVersion {
    type Err = ParseFirmwareVersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<WireVersion>().map(Self::from)
    }
}

impl fmt::Display for FirmwareVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let core = self.core;
        match self.channel {
            FirmwareChannel::Unknown | FirmwareChannel::Stable => WireVersion::Stable { core },
            FirmwareChannel::Nightly => WireVersion::Nightly {
                core,
                date: self.date,
                time: self.time,
                commit: self.commit,
            },
            FirmwareChannel::Dev => WireVersion::Dev {
                core,
                commit: self.source_known.then_some(self.commit),
                dirty: self.dirty,
            },
        }
        .fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::{FirmwareChannel, FirmwareVersion};

    const NIGHTLY: &str = "1.2.4-nightly.20261111.t201500.gabcdef012345";

    fn version(text: &str) -> FirmwareVersion {
        text.parse()
            .unwrap_or_else(|error| panic!("{text:?} must parse: {error}"))
    }

    #[test]
    fn stable_and_nightly_text_round_trips() {
        for text in ["0.0.0", "1.2.3", "4294967295.0.1", NIGHTLY] {
            assert_eq!(version(text).to_string(), text);
        }
        let nightly = version(NIGHTLY);
        assert_eq!(nightly.core, [1, 2, 4]);
        assert_eq!(nightly.channel, FirmwareChannel::Nightly);
        assert_eq!(nightly.date, 20_261_111);
        assert_eq!(nightly.time, 201_500);
        assert_eq!(nightly.commit, [0xab, 0xcd, 0xef, 0x01, 0x23, 0x45]);
    }

    #[test]
    fn dev_stamps_round_trip_and_keep_unknown_source_distinct() {
        for text in [
            "1.2.3-dev+gabcdef012345",
            "1.2.3-dev+gabcdef012345.dirty",
            "1.2.3-dev",
        ] {
            assert_eq!(version(text).to_string(), text);
        }
        let known = version("1.2.3-dev+gabcdef012345.dirty");
        assert_eq!(known.channel, FirmwareChannel::Dev);
        assert!(known.source_known && known.dirty);
        assert!(!version("1.2.3-dev").source_known);
        assert!(version("1.2.3-dev") < version("1.2.3"));
    }

    #[test]
    fn nightly_time_keeps_its_leading_zeros() {
        let text = "1.2.4-nightly.20261111.t020000.g000000000001";
        assert_eq!(version(text).time, 20_000);
        assert_eq!(version(text).to_string(), text);
    }

    #[test]
    fn unreported_version_is_not_known() {
        assert_eq!(FirmwareVersion::default().known(), None);
        assert_eq!(version("0.0.0").known(), Some(version("0.0.0")));
    }

    #[test]
    fn ordering_follows_semver_precedence() {
        let ascending = [
            "1.2.3",
            "1.2.4-nightly.20261111.t201500.gabcdef012345",
            "1.2.4-nightly.20261111.t201501.g000000000000",
            "1.2.4-nightly.20261112.t000000.g000000000000",
            "1.2.4",
            "1.10.0-nightly.20260101.t000000.g000000000000",
            "1.10.0",
            "2.0.0",
        ];
        for pair in ascending.windows(2) {
            assert!(
                version(pair[0]) < version(pair[1]),
                "{} must precede {}",
                pair[0],
                pair[1]
            );
        }
    }
}
