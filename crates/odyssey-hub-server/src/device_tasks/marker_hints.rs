//! Which marker hints a tracker gets.
//!
//! A hint lists the report-grid positions the tracker matched to the marker pattern. lite1
//! firmware uses it to restrict its exposure controller to real markers (see
//! `odyssey_cv::exposure` for the whole loop). `tracking.rs` calls [`MarkerHints::matched`] for
//! every marker report, and the handler sends what is due. There is no hint unless enough markers
//! matched, so hints flow only while tracking; the firmware drops a hint after about 300 ms and
//! falls back to shape heuristics.

use std::time::Instant;

use odyssey_protocol::marker_hint::{MIN_INTERVAL, MIN_POINTS, MarkerHint};

#[derive(Debug, Default)]
pub(super) struct MarkerHints {
    due: Option<MarkerHint>,
    last: Option<Instant>,
}

impl MarkerHints {
    /// The frame shows markers at `points` (report coordinates of those matched to the pattern),
    /// which should be this bright.
    pub(super) fn matched(&mut self, now: Instant, points: &[[u16; 2]], brightness: u32) {
        let too_early = |last| now.saturating_duration_since(last) < MIN_INTERVAL;
        if points.len() < MIN_POINTS || self.last.is_some_and(too_early) {
            return;
        }
        self.last = Some(now);
        self.due = Some(MarkerHint::new(points, brightness));
    }

    pub(super) const fn take(&mut self) -> Option<MarkerHint> {
        self.due.take()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const POINTS: [[u16; 2]; 4] = [[100, 200], [300, 400], [500, 600], [700, 800]];

    #[test]
    fn a_hint_has_the_matched_points_and_is_due_once() {
        let mut hints = MarkerHints::default();
        assert_eq!(hints.take(), None);
        hints.matched(Instant::now(), &POINTS, 7);
        let hint = hints.take().expect("a hint is due");
        hint.validate().expect("canonical hint");
        assert_eq!((hint.points(), hint.brightness), (&POINTS[..], 7));
        assert_eq!(hints.take(), None);
    }

    #[test]
    fn never_exceeds_ten_hertz() {
        let mut hints = MarkerHints::default();
        let start = Instant::now();
        let due = (0..1000).step_by(5).filter(|ms| {
            hints.matched(start + Duration::from_millis(*ms), &POINTS, 0);
            hints.take().is_some()
        });
        assert!(due.eq((0..1000).step_by(100)));
    }

    #[test]
    fn too_few_points_give_no_hint_and_do_not_start_the_interval() {
        let mut hints = MarkerHints::default();
        let start = Instant::now();
        hints.matched(start, &POINTS[..MIN_POINTS - 1], 0);
        assert_eq!(hints.take(), None);
        hints.matched(start, &POINTS, 0);
        assert!(hints.take().is_some());
    }
}
