//! Diagnosis of frames that show enough markers to start while the filter has no pose.

use std::time::{Duration, Instant};

use nalgebra::{UnitVector3, Vector3};
use odyssey_cv::foveated::{Marker, identify_markers_nf_wf2};

use super::{Calibrations, MARKERS};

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
    /// Records one frame. Returns how long the markers have gone unmatched if a report is due.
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
/// alone, which points down whenever the unit is still. `other_screens` is whether there are
/// calibrated screens that the tracker doesn't follow.
pub(super) fn reason(
    markers: &[Marker],
    gravity: UnitVector3<f32>,
    accel: Vector3<f32>,
    calibrations: &Calibrations,
    other_screens: bool,
) -> &'static str {
    if markers.len() < MARKERS && (other_screens || calibrations.iter().len() > 1) {
        return "one marker is missing, and with several screens tracking needs all six to start";
    }
    let fits = |gravity| {
        calibrations.for_cv().iter().any(|screen| {
            let screen = std::slice::from_ref(screen);
            identify_markers_nf_wf2(markers, &[], gravity, screen)
                .1
                .is_some()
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
