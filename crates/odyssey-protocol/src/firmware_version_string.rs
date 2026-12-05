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

impl TryFrom<&str> for FirmwareVersionString {
    type Error = FirmwareVersionStringError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        let mut result = heapless::String::new();
        result
            .push_str(value)
            .map_err(|_| FirmwareVersionStringError::TooLong)?;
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

#[cfg(feature = "minicbor")]
impl<C> minicbor::Encode<C> for FirmwareVersionString {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.str(self.as_str())?;
        Ok(())
    }
}

#[cfg(feature = "minicbor")]
impl<C> minicbor::CborLen<C> for FirmwareVersionString {
    fn cbor_len(&self, _ctx: &mut C) -> usize {
        let len = self.as_str().len();
        len + if len <= 23 { 1 } else { 2 }
    }
}

#[cfg(feature = "minicbor")]
impl<'b, C> minicbor::Decode<'b, C> for FirmwareVersionString {
    fn decode(
        d: &mut minicbor::Decoder<'b>,
        _ctx: &mut C,
    ) -> Result<Self, minicbor::decode::Error> {
        Self::try_from(d.str()?)
            .map_err(|_| minicbor::decode::Error::message("firmware version exceeds 80 bytes"))
    }
}
