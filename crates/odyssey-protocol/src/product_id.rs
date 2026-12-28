use odyssey_protocol_macros::protocol_type;

/// Nordic Semiconductor's USB vendor id, which every Odyssey device uses.
///
/// Since: Unreleased.
pub const USB_VENDOR_ID: u16 = 0x1915;

/// Since: Odyssey Desktop 0.6.0.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass(from_py_object))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ProductId {
    AtsVm = 0x520f,
    AtsLite = 0x5210,
    AtsPro = 0x5211,
    Mux = 0x5212,
    /// Since: Unreleased.
    MarkerBoard = 0x5213,
}

impl ProductId {
    const ALL: [Self; 5] = [
        Self::AtsVm,
        Self::AtsLite,
        Self::AtsPro,
        Self::Mux,
        Self::MarkerBoard,
    ];

    /// Since: Odyssey Desktop 0.6.0.
    pub fn from_u16(value: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|id| *id as u16 == value)
    }

    /// Whether the device sees markers, rather than passing on what trackers send.
    ///
    /// Since: Unreleased.
    pub fn is_tracker(self) -> bool {
        match self {
            Self::AtsVm | Self::AtsLite | Self::AtsPro => true,
            Self::Mux | Self::MarkerBoard => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dongles_and_marker_boards_are_no_trackers() {
        let trackers = [0x520f, 0x5210, 0x5211, 0x5212, 0x5213]
            .map(|id| ProductId::from_u16(id).unwrap().is_tracker());
        assert_eq!(trackers, [true, true, true, false, false]);
    }
}
