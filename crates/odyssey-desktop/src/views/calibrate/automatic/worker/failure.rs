//! Why a session ended, in categories coarse enough to give advice on.

use odyssey_autocalib::session::{SessionError, SideSet, SpotsError};
use odyssey_autocalib::solve::SolveError;

use crate::views::calibrate::automatic::kind::SizeOrigin;

/// What went wrong, coarsely enough to give advice. `details` keeps the
/// technical text for the Details section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub kind: FailureKind,
    pub details: String,
    /// Whether the camera is still open and a retry can reuse it.
    pub camera_open: bool,
    /// Where the declared size came from, which changes what to tell the tech
    /// when it is refused.
    pub size_origin: Option<SizeOrigin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureKind {
    /// The camera would not start.
    CameraOpen,
    /// The camera stopped delivering frames or reported an error.
    CameraLost,
    /// The pattern was not found while measuring the screen.
    ScreenDots,
    /// The depth data did not describe a flat screen.
    ScreenDepth,
    /// The measured screen cannot be right: mirrored, edge-on, or dots that do
    /// not agree with a flat panel.
    ScreenGeometry,
    /// The markers could not be found at their places.
    Markers,
    /// The display cuts off the picture's border on these sides.
    EdgesCropped(SideSet),
    /// All spots are too close together.
    SpotsTooClose,
    /// The spots fit each other, but not well enough for an exact result.
    SpotsUncertain,
    /// The spots don't show the same thing, so something moved in between.
    SpotsDisagree,
    /// The declared size is not a usable size.
    SizeInvalid,
    /// The declared size has a different shape than the picture.
    SizeShape,
    Internal,
}

/// Where the button on the problem page leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NextStep {
    Setup,
    /// Measure again from the same spot.
    Position,
    /// Measure all spots again.
    FirstSpot,
    Markers,
}

impl Failure {
    pub(crate) fn next_step(&self) -> NextStep {
        match self.kind {
            FailureKind::Markers if self.camera_open => NextStep::Markers,
            FailureKind::CameraOpen
            | FailureKind::CameraLost
            | FailureKind::ScreenDots
            | FailureKind::ScreenDepth
            | FailureKind::ScreenGeometry
            | FailureKind::Markers
            | FailureKind::EdgesCropped(_)
            | FailureKind::SpotsTooClose
            | FailureKind::SpotsUncertain => NextStep::Position,
            // Nobody knows which of the spots is the wrong one.
            FailureKind::SpotsDisagree => NextStep::FirstSpot,
            // The size lives in Setup. Trying again would meet the same error.
            FailureKind::SizeInvalid | FailureKind::SizeShape | FailureKind::Internal => {
                NextStep::Setup
            }
        }
    }
}

impl FailureKind {
    pub(super) fn of_solve(error: &SolveError) -> Self {
        match error {
            SolveError::Camera(_) => Self::CameraLost,
            SolveError::PatternNotFound(_) => Self::ScreenDots,
            SolveError::TooFewDepthPoints { .. } | SolveError::NoPlane => Self::ScreenDepth,
            SolveError::DegeneratePose
            | SolveError::Mirrored
            | SolveError::DotsInconsistent
            | SolveError::InvalidCalibration(_) => Self::ScreenGeometry,
            SolveError::KnownSizeInvalid => Self::SizeInvalid,
            SolveError::KnownSizeAspectMismatch { .. } => Self::SizeShape,
        }
    }

    pub(super) fn of_session(error: &SessionError) -> Self {
        match error {
            SessionError::Camera(_) => Self::CameraLost,
            SessionError::Solve(e) => Self::of_solve(e),
            SessionError::Markers(_) => Self::Markers,
            SessionError::EdgesCropped(sides) => Self::EdgesCropped(*sides),
            SessionError::Spots(SpotsError::TooClose { .. }) => Self::SpotsTooClose,
            SessionError::Spots(SpotsError::Uncertain { .. }) => Self::SpotsUncertain,
            SessionError::Spots(
                SpotsError::Inconsistent { .. }
                | SpotsError::OtherMarkers
                | SpotsError::Folded
                | SpotsError::Placement(_),
            ) => Self::SpotsDisagree,
            SessionError::Cancelled
            | SessionError::ScreenNotMeasured
            | SessionError::MarkersNotMeasured => Self::Internal,
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_autocalib::camera::CameraError;

    use super::*;

    #[test]
    fn solve_errors_map_to_advice_categories() {
        use odyssey_autocalib::pattern::DetectFailure;
        let kind = |e: SolveError| FailureKind::of_session(&SessionError::Solve(e));
        assert_eq!(
            kind(SolveError::PatternNotFound(DetectFailure::NoDots {
                blobs: 0
            })),
            FailureKind::ScreenDots
        );
        assert_eq!(kind(SolveError::NoPlane), FailureKind::ScreenDepth);
        assert_eq!(
            kind(SolveError::TooFewDepthPoints { found: 3 }),
            FailureKind::ScreenDepth
        );
        assert_eq!(kind(SolveError::Mirrored), FailureKind::ScreenGeometry);
        assert_eq!(
            FailureKind::of_session(&SessionError::Camera(CameraError::Timeout)),
            FailureKind::CameraLost
        );
        assert_eq!(
            kind(SolveError::Camera(CameraError::InvalidData(
                "bad frame dimensions"
            ))),
            FailureKind::CameraLost
        );
        assert_eq!(kind(SolveError::KnownSizeInvalid), FailureKind::SizeInvalid);
        assert_eq!(
            kind(SolveError::KnownSizeAspectMismatch {
                known_aspect: 1.6,
                screen_aspect: 1.78
            }),
            FailureKind::SizeShape
        );
        let spots = |e| FailureKind::of_session(&SessionError::Spots(e));
        assert_eq!(
            spots(SpotsError::TooClose { degrees: 5.0 }),
            FailureKind::SpotsTooClose
        );
        assert_eq!(spots(SpotsError::OtherMarkers), FailureKind::SpotsDisagree);
        let sides = SideSet {
            top: true,
            left: true,
            ..SideSet::default()
        };
        assert_eq!(
            FailureKind::of_session(&SessionError::EdgesCropped(sides)),
            FailureKind::EdgesCropped(sides)
        );
    }
}
