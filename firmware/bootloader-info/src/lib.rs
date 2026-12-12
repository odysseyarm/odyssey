//! The version record a stage2 bootloader leaves in its own flash region so the
//! application can report which bootloader is installed.
//!
//! Address rule: the record occupies the last [`LEN`] bytes of the bootloader's
//! flash region, so it sits at `region_end - LEN` ([`address`]). The bootloader
//! build script links the static there; apps and the host tooling find it from the
//! region end in `memory-*.kdl`, which every image already knows. An old
//! bootloader has no record: its last bytes are erased flash or code, and
//! [`BootloaderInfo::version_from_bytes`] answers `None` for them.

#![no_std]

/// Marks a record: the bytes of `"OBLS"` read as a big-endian number, stored
/// little-endian.
///
/// Since: Unreleased.
pub const MAGIC: u32 = 0x4F42_4C53;

/// Longest version text a record holds, matching the firmware identity bound of
/// the Odyssey protocol.
///
/// Since: Unreleased.
pub const MAX_VERSION: usize = 52;

/// Size of the record in bytes: the magic, the text length, the text, and zero padding to a
/// whole flash word.
///
/// Since: Unreleased.
pub const LEN: usize = 60;

/// The record a bootloader embeds. Layout is frozen: the magic little-endian, one
/// length byte, then the UTF-8 version text padded with zeros.
///
/// Since: Unreleased.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootloaderInfo {
    bytes: [u8; LEN],
}

const _: () = assert!(size_of::<BootloaderInfo>() == LEN);
const _: () = assert!(4 + 1 + MAX_VERSION <= LEN);

impl BootloaderInfo {
    /// The record for a bootloader whose full version is `version`.
    ///
    /// # Panics
    ///
    /// Panics, at compile time in a `static`, when `version` is empty or longer
    /// than [`MAX_VERSION`] bytes.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn new(version: &str) -> Self {
        let text = version.as_bytes();
        assert!(
            !text.is_empty() && text.len() <= MAX_VERSION,
            "bootloader version must be 1 to MAX_VERSION bytes"
        );
        let mut bytes = [0u8; LEN];
        let magic = MAGIC.to_le_bytes();
        let mut index = 0;
        while index < 4 {
            bytes[index] = magic[index];
            index += 1;
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the assert above bounds the length to MAX_VERSION"
        )]
        {
            bytes[4] = text.len() as u8;
        }
        index = 0;
        while index < text.len() {
            bytes[5 + index] = text[index];
            index += 1;
        }
        Self { bytes }
    }

    /// The version text when `bytes` holds a record, `None` otherwise (a
    /// bootloader that predates the record, or a damaged one).
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn version_from_bytes(bytes: &[u8; LEN]) -> Option<&str> {
        if u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != MAGIC {
            return None;
        }
        let len = usize::from(bytes[4]);
        if len == 0 || len > MAX_VERSION {
            return None;
        }
        core::str::from_utf8(&bytes[5..5 + len]).ok()
    }

    /// The record as stored in flash.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; LEN] {
        self.bytes
    }
}

/// Flash address of the record for a bootloader region that ends at `region_end`
/// (exclusive).
///
/// Since: Unreleased.
#[must_use]
pub const fn address(region_end: u32) -> u32 {
    region_end - LEN as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_layout_is_frozen() {
        let bytes = BootloaderInfo::new("0.0.7-dev+gabcdef012345").to_bytes();
        assert_eq!(&bytes[..5], &[0x53, 0x4C, 0x42, 0x4F, 23]);
        assert_eq!(&bytes[5..28], b"0.0.7-dev+gabcdef012345");
        assert!(bytes[28..].iter().all(|&byte| byte == 0));
        assert_eq!(
            BootloaderInfo::version_from_bytes(&bytes),
            Some("0.0.7-dev+gabcdef012345")
        );
    }

    #[test]
    fn missing_or_damaged_records_read_as_none() {
        assert_eq!(BootloaderInfo::version_from_bytes(&[0xFF; LEN]), None);
        assert_eq!(BootloaderInfo::version_from_bytes(&[0; LEN]), None);
        let mut bytes = BootloaderInfo::new("1.0.0").to_bytes();
        bytes[4] = u8::try_from(MAX_VERSION + 1).expect("fits");
        assert_eq!(BootloaderInfo::version_from_bytes(&bytes), None);
        bytes[4] = 2;
        bytes[5] = 0xFF;
        assert_eq!(BootloaderInfo::version_from_bytes(&bytes), None);
    }

    #[test]
    fn record_sits_in_last_bytes_of_region() {
        assert_eq!(address(0x2000 + 44 * 1024), 0xCFC4);
    }
}
