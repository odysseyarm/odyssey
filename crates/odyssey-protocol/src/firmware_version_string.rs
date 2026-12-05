use odyssey_protocol_macros::protocol_type;

/// Complete firmware identity, bounded to 80 UTF-8 bytes.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "serde", serde(transparent))]
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FirmwareVersionString(pub heapless::String<80>);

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
