//! The wizard's stages and where each sits on the stepper.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stage {
    Setup,
    /// The phone takes its photos.
    Phone,
    Position,
    Measuring,
    Markers,
    MeasuringMarkers,
    Review,
    Saved,
    Problem,
}

impl Stage {
    pub(crate) const STEPS: [&'static str; 5] =
        ["Setup", "Position", "Measure", "Markers", "Review"];
    /// With a depth camera that measures from several spots. The screen and its markers are
    /// measured together at each one.
    pub(crate) const SPOT_STEPS: [&'static str; 5] = ["Setup", "Middle", "Left", "Right", "Review"];
    pub(crate) const PHONE_STEPS: [&'static str; 3] = ["Setup", "Photos", "Review"];

    /// Index into [`Self::STEPS`]. `Saved` is one past the end, so every step
    /// shows as done.
    pub(crate) fn step(self) -> usize {
        match self {
            Self::Setup | Self::Problem => 0,
            Self::Position | Self::Phone => 1,
            Self::Measuring => 2,
            Self::Markers | Self::MeasuringMarkers => 3,
            Self::Review => 4,
            Self::Saved => 5,
        }
    }

    /// Index into [`Self::SPOT_STEPS`], like [`Self::step`], with `spots` finished ones.
    pub(crate) fn spot_step(self, spots: usize) -> usize {
        match self {
            Self::Position | Self::Measuring | Self::Markers | Self::MeasuringMarkers => 1 + spots,
            _ => self.step(),
        }
    }

    /// Index into [`Self::PHONE_STEPS`], like [`Self::step`].
    pub(crate) fn phone_step(self) -> usize {
        match self {
            Self::Phone => 1,
            Self::Review => 2,
            Self::Saved => 3,
            _ => 0,
        }
    }
}
