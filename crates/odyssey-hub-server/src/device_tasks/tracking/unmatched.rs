//! Diagnosis of frames that show a full marker pattern while the filter has no pose.

use std::time::{Duration, Instant};

use arrayvec::ArrayVec;
use nalgebra::{Point2, UnitVector3, Vector3};
use odyssey_cv::foveated::identify_markers_from_screen_calibration;

use super::ScreenCalibrationList;

/// Acquiring a screen takes a few frames, so a shorter wait is normal.
const FIRST_REPORT: Duration = Duration::from_millis(500);
const REPEAT: Duration = Duration::from_secs(10);

/// Limits reports to one per dropout, repeated while it lasts.
#[derive(Debug, Default)]
pub(super) struct UnmatchedFrames {
    since: Option<Instant>,
    next_report: Option<Instant>,
}

impl UnmatchedFrames {
    /// Records one frame. Returns how long full patterns have gone unmatched if a report is due.
    pub(super) fn record(&mut self, unmatched: bool, now: Instant) -> Option<Duration> {
        if !unmatched {
            *self = Self::default();
            return None;
        }
        let since = *self.since.get_or_insert(now);
        if now < *self.next_report.get_or_insert(since + FIRST_REPORT) {
            return None;
        }
        self.next_report = Some(now + REPEAT);
        Some(now - since)
    }
}

/// Compares the matcher's answer for the filtered gravity with its answer for the accelerometer
/// alone, which points down whenever the unit is still.
pub(super) fn reason(
    points: &ArrayVec<Point2<f32>, 16>,
    gravity: UnitVector3<f32>,
    accel: Vector3<f32>,
    calibrations: &ScreenCalibrationList,
) -> &'static str {
    let fits = |gravity| {
        calibrations.iter().any(|(_, calibration)| {
            identify_markers_from_screen_calibration(points, gravity, calibration, 0.0).is_some()
        })
    };
    if fits(gravity) {
        "the markers fit a screen, but tracking did not start"
    } else if UnitVector3::try_new(Vector3::new(accel.x, accel.z, accel.y), 1.0).is_some_and(fits) {
        "the filtered tilt is wrong: the markers fit with the accelerometer's tilt"
    } else {
        "the markers fit no screen at this tilt"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropout_is_reported_once_and_then_every_ten_seconds() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut frames = UnmatchedFrames::default();
        assert_eq!(frames.record(true, at(0)), None);
        assert_eq!(frames.record(true, at(499)), None);
        assert_eq!(
            frames.record(true, at(500)),
            Some(Duration::from_millis(500))
        );
        assert_eq!(frames.record(true, at(10_499)), None);
        assert_eq!(
            frames.record(true, at(10_500)),
            Some(Duration::from_millis(10_500))
        );
        assert_eq!(frames.record(false, at(10_510)), None);
        assert_eq!(
            frames.record(true, at(10_520)),
            None,
            "a new dropout waits again"
        );
        assert_eq!(
            frames.record(true, at(11_020)),
            Some(Duration::from_millis(500))
        );
    }
}
