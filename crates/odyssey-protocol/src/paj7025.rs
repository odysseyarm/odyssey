//! The settings that a PAJ7025 tracks with. Hosts refuse others, because the sensor then reports
//! nothing, or something else than it was set to.
//!
//! Since: Unreleased.

use core::ops::RangeInclusive;

/// Time between two frames, in steps of 100 ns. The shortest one gives 200 frames per second.
///
/// Since: Unreleased.
pub const FRAME_PERIODS: RangeInclusive<u32> = 49_780..=0xf_ffff;
/// Area of the largest object that is reported. It must not be below that of the smallest one.
///
/// Since: Unreleased.
pub const LARGEST_AREAS: RangeInclusive<u16> = 1..=0x3fff;
/// How many objects are reported.
///
/// Since: Unreleased.
pub const OBJECT_COUNTS: RangeInclusive<u8> = 1..=16;
/// The coordinate of an object at the far edge of the picture.
///
/// Since: Unreleased.
pub const RESOLUTIONS: RangeInclusive<u16> = 1..=4095;

/// Part of the frame period in which the sensor can't expose, in steps of 100 ns.
const READOUT: u32 = 27_000;

/// Returns the exposure times that fit in a frame period, in steps of 200 ns.
///
/// Since: Unreleased.
#[must_use]
pub fn exposures(frame_period: u32) -> RangeInclusive<u16> {
    let longest = frame_period.saturating_sub(READOUT) / 2;
    100..=u16::try_from(longest).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exposure_leaves_time_to_read_the_frame() {
        assert_eq!(exposures(*FRAME_PERIODS.start()), 100..=11_390);
        assert_eq!(exposures(*FRAME_PERIODS.end()), 100..=u16::MAX);
        assert!(exposures(0).is_empty());
    }
}
