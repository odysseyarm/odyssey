//! The camera sensors of Odyssey trackers.

/// A camera sensor with its lens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sensor {
    /// The near-field one of the two cameras of an ATS VM or a legacy ATS Lite.
    Paj7025NearField,
    /// The wide-field one.
    Paj7025WideField,
    /// The only camera of an ATS Lite1.
    Pag7665,
}

impl Sensor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Paj7025NearField => "PAJ7025 near field",
            Self::Paj7025WideField => "PAJ7025 wide field",
            Self::Pag7665 => "PAG7665QN",
        }
    }

    /// Width and height of its pictures.
    pub fn resolution(self) -> (u16, u16) {
        match self {
            Self::Paj7025NearField | Self::Paj7025WideField => (98, 98),
            Self::Pag7665 => (320, 240),
        }
    }

    /// Whether a few circles are enough to tell how much the lens bends the picture.
    ///
    /// The near-field lens bends it so little that they only leave a guess, and that guess would be
    /// far off where no circle was. A chessboard has enough corners for every sensor.
    pub(crate) fn bends_circles(self) -> bool {
        self != Self::Paj7025NearField
    }
}
