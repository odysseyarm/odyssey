use odyssey_protocol_macros::protocol_type;

/// Longest firmware identity in UTF-8 bytes. Three identities fit one `Hello` inside
/// [`crate::v1::MAX_RELAYED_TRANSFER`]; a Nightly stamp adds 39 bytes to its `X.Y.Z` core.
///
/// Since: Unreleased.
pub const FIRMWARE_VERSION_LEN: usize = 52;

/// Complete firmware identity, bounded to [`FIRMWARE_VERSION_LEN`] UTF-8 bytes.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "serde", serde(transparent))]
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FirmwareVersionString(pub heapless::String<FIRMWARE_VERSION_LEN>);

impl FirmwareVersionString {
    /// Return firmware identity as UTF-8 text.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl core::str::FromStr for FirmwareVersionString {
    type Err = FirmwareVersionStringError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut result = heapless::String::new();
        result
            .push_str(value)
            .map_err(|_capacity| FirmwareVersionStringError::TooLong)?;
        Ok(Self(result))
    }
}

impl core::ops::Deref for FirmwareVersionString {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

/// Firmware identity exceeded its wire bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareVersionStringError {
    TooLong,
}
