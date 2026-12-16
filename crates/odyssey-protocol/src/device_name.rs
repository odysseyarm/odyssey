use odyssey_protocol_macros::protocol_type;

/// A device name, at most 32 bytes.
///
/// This is a newtype because pyo3 cannot convert `heapless::String`. It serializes
/// transparently.
///
/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "serde", serde(transparent))]
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceName(pub heapless::String<32>);

impl DeviceName {
    /// Returns the name as a string slice.
    ///
    /// Since: Odyssey Desktop 0.6.0.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Creates a name from `s`, truncated to at most 32 bytes without splitting a character.
    ///
    /// Names that arrive off the wire are truncated the same way.
    ///
    /// Since: Odyssey Desktop 0.6.0.
    pub fn from_str_lossy(s: &str) -> Self {
        let mut out = heapless::String::new();
        for c in s.chars() {
            if out.push(c).is_err() {
                break;
            }
        }
        Self(out)
    }
}

impl core::ops::Deref for DeviceName {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl From<heapless::String<32>> for DeviceName {
    fn from(value: heapless::String<32>) -> Self {
        Self(value)
    }
}

impl From<DeviceName> for heapless::String<32> {
    fn from(value: DeviceName) -> Self {
        value.0
    }
}
