//! The shot detection modes that a tracker has, and the one it uses.

use odyssey_protocol_macros::protocol_type;

use super::{Error, ShotDetectionMode};
use crate::List;

/// Maximum number of modes in one [`ShotDetectionModes`].
///
/// The endpoint key does not encode it, so it cannot grow after a release.
///
/// Since: Unreleased.
pub const MAX_SHOT_DETECTION_MODES: usize = 8;

/// Answers [`Request::GetShotDetectionModes`](super::Request::GetShotDetectionModes).
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotDetectionModes {
    /// The mode that the tracker uses.
    pub selected: ShotDetectionMode,
    /// Every mode that the tracker has, its default first.
    pub available: List<ShotDetectionMode, MAX_SHOT_DETECTION_MODES>,
}

impl ShotDetectionModes {
    /// Returns the modes of a tracker that has `available`, its default first.
    ///
    /// `saved` is the code in the tracker's settings. The tracker uses its default if it saved
    /// nothing, or if other firmware saved a mode that this one does not have.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn from_saved<const N: usize>(
        saved: Option<u16>,
        available: [ShotDetectionMode; N],
    ) -> Self {
        const { assert!(N > 0 && N <= MAX_SHOT_DETECTION_MODES) };
        let selected = saved
            .map(ShotDetectionMode::from_code)
            .filter(|saved| available.contains(saved))
            .unwrap_or(available[0]);
        Self {
            selected,
            available: List(available.into_iter().collect()),
        }
    }

    /// Returns the code to save for `wanted`.
    ///
    /// # Errors
    /// Returns [`Error::InvalidArgument`] if the tracker does not have it.
    ///
    /// Since: Unreleased.
    pub fn code_for(&self, wanted: ShotDetectionMode) -> Result<u16, Error> {
        if self.available.contains(&wanted) {
            Ok(wanted.code())
        } else {
            Err(Error::InvalidArgument)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LATER: ShotDetectionMode = ShotDetectionMode::Unknown(2);

    #[test]
    fn a_tracker_uses_what_was_saved_if_it_has_it_and_its_default_otherwise() {
        let both = [ShotDetectionMode::Threshold, ShotDetectionMode::Smart];
        for (saved, selected) in [
            (None, ShotDetectionMode::Threshold),
            (Some(0), ShotDetectionMode::Threshold),
            (Some(1), ShotDetectionMode::Smart),
            // Newer firmware saved it.
            (Some(2), ShotDetectionMode::Threshold),
        ] {
            let modes = ShotDetectionModes::from_saved(saved, both);
            assert_eq!(modes.selected, selected, "{saved:?}");
            assert_eq!(modes.available[..], both);
        }
        // Firmware that no longer has what was saved, and has another default.
        let modes = ShotDetectionModes::from_saved(Some(0), [ShotDetectionMode::Smart, LATER]);
        assert_eq!(modes.selected, ShotDetectionMode::Smart);
    }

    #[test]
    fn only_a_mode_that_the_tracker_has_can_be_saved() {
        let both = [ShotDetectionMode::Threshold, ShotDetectionMode::Smart];
        let modes = ShotDetectionModes::from_saved(None, both);
        for (wanted, code) in [
            (ShotDetectionMode::Threshold, Ok(0)),
            (ShotDetectionMode::Smart, Ok(1)),
            (LATER, Err(Error::InvalidArgument)),
        ] {
            assert_eq!(modes.code_for(wanted), code);
        }
    }
}
