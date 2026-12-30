//! What arrives over a link, what is missing and what is late, for the log. Bad aim can come from the
//! radio, the computer or the maths, and without numbers a log doesn't say which.

use std::fmt;
use std::time::Duration;

use tokio::time::Instant;
use tracing::info;

use super::sensor_streams::DeviceStreamEvent;
use super::tracking::MAX_COAST_US;

/// How much is counted together. While something is wrong, each has its line in the log.
const WINDOW: Duration = Duration::from_secs(30);

/// Motion that is handled this much later than usual makes the aim stop for a moment and then jump.
const MAX_LATE: Duration = Duration::from_millis(50);

/// The clocks of the computer and the unit may drift apart by one part in this many.
const DRIFT: i64 = 10_000;

/// Bluetooth ends a link that is silent for this long. A longer gap is time in which the unit sent
/// over its other link.
const MAX_GAP_US: u32 = 2_000_000;

/// Counts the reports that a unit sends over one link. Logs a window with much motion missing or
/// late, and the sum when it is dropped.
pub(super) struct LinkHealth {
    link: &'static str,
    /// Both start with a report, because a link can be kept for later without any.
    all: Option<Counts>,
    window: Option<Counts>,
    /// The end of the last motion report on the unit's clock, and when it was handled.
    last_motion: Option<(u32, Instant)>,
    /// How much later than usual that was.
    late_us: i64,
}

/// The reports since `start`. Its text goes into the log.
struct Counts {
    start: Instant,
    motion_reports: u32,
    frames: u32,
    missing_us: u64,
    longest_gap_us: u32,
    latest_us: i64,
}

impl LinkHealth {
    pub(super) fn new(link: &'static str) -> Self {
        Self {
            link,
            all: None,
            window: None,
            last_motion: None,
            late_us: 0,
        }
    }

    /// Takes in the reports of one transfer.
    pub(super) fn received(&mut self, reports: &[DeviceStreamEvent]) {
        let now = Instant::now();
        for report in reports {
            let mut gap_us = None;
            if let DeviceStreamEvent::Imu(motion) = report {
                let mean = &motion.mean;
                if let Some((last, handled)) = self.last_motion.replace((mean.timestamp, now)) {
                    let start = mean.timestamp.wrapping_sub(mean.duration_us);
                    gap_us = Some(start.wrapping_sub(last)).filter(|gap_us| *gap_us <= MAX_GAP_US);
                    let sent_after = i64::from(mean.timestamp.wrapping_sub(last));
                    let handled_after = now.duration_since(handled).as_micros() as i64;
                    self.late_us = late(self.late_us, sent_after, handled_after);
                }
            }
            for counts in [&mut self.all, &mut self.window] {
                let counts = counts.get_or_insert_with(Counts::new);
                counts.add(report, gap_us.unwrap_or(0), self.late_us);
            }
        }
        let window = self
            .window
            .take_if(|window| window.start.elapsed() >= WINDOW);
        if let Some(window) = window
            && window.is_bad()
        {
            info!("Motion is missing or late over {}: {window}", self.link);
        }
    }
}

/// How late a report is, if the one before it was `before_us` late, was sent `sent_after_us` earlier
/// and handled `handled_after_us` earlier.
///
/// The two clocks have nothing in common, so the quickest report so far counts as on time.
fn late(before_us: i64, sent_after_us: i64, handled_after_us: i64) -> i64 {
    let drift_us = handled_after_us / DRIFT;
    (before_us + handled_after_us - sent_after_us - drift_us).max(0)
}

impl Drop for LinkHealth {
    fn drop(&mut self) {
        // Every register access restarts the streams, which needs no line.
        if let Some(all) = &self.all
            && all.start.elapsed() >= WINDOW
        {
            info!("Reports over {} have ended: {all}", self.link);
        }
    }
}

impl Counts {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            motion_reports: 0,
            frames: 0,
            missing_us: 0,
            longest_gap_us: 0,
            latest_us: 0,
        }
    }

    fn add(&mut self, report: &DeviceStreamEvent, gap_us: u32, late_us: i64) {
        self.motion_reports += u32::from(matches!(report, DeviceStreamEvent::Imu(_)));
        self.frames += u32::from(report.is_frame());
        self.missing_us += u64::from(gap_us);
        self.longest_gap_us = self.longest_gap_us.max(gap_us);
        self.latest_us = self.latest_us.max(late_us);
    }

    /// Whether the aim stopped once, or more than 1% of the motion is missing.
    fn is_bad(&self) -> bool {
        self.longest_gap_us > MAX_COAST_US
            || self.latest_us > MAX_LATE.as_micros() as i64
            || u128::from(self.missing_us) * 100 > self.start.elapsed().as_micros()
    }
}

impl fmt::Display for Counts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.start.elapsed().as_secs_f64();
        write!(
            f,
            "in {seconds:.0} s, {:.0} motion reports and {:.0} camera frames a second, {} ms of \
             motion missing, {} ms at most at a time, handled up to {} ms late",
            f64::from(self.motion_reports) / seconds,
            f64::from(self.frames) / seconds,
            self.missing_us / 1000,
            self.longest_gap_us / 1000,
            self.latest_us / 1000,
        )
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::Vector3;
    use odyssey_protocol::ImuReport;
    use proptest::prelude::*;

    use super::*;

    const REPORT_US: u32 = 5_000;

    /// Sends 200 motion reports a second for `seconds`, except for those that `lost` picks. The
    /// unit's clock wraps after a second.
    async fn counts_after(seconds: u32, lost: impl Fn(u32) -> bool) -> (Counts, Counts) {
        let mut health = LinkHealth::new("a test");
        // Nothing comes over a link that is kept for later.
        tokio::time::advance(WINDOW).await;
        for index in 0..seconds * 200 {
            if !lost(index) {
                let timestamp = (u32::MAX - 1_000_000).wrapping_add(index * REPORT_US);
                health.received(&[motion(timestamp)]);
            }
            tokio::time::advance(Duration::from_micros(REPORT_US.into())).await;
        }
        (health.all.take().unwrap(), health.window.take().unwrap())
    }

    #[tokio::test(start_paused = true)]
    async fn a_good_link_misses_nothing() {
        let (all, window) = counts_after(20, |_| false).await;
        assert_eq!(
            all.to_string(),
            "in 20 s, 200 motion reports and 0 camera frames a second, 0 ms of motion missing, \
             0 ms at most at a time, handled up to 0 ms late"
        );
        assert!(!window.is_bad());
    }

    #[tokio::test(start_paused = true)]
    async fn lost_reports_count_as_missing_motion() {
        // One of 200 is nothing to worry about, and three in a row of 200 are.
        let (all, window) = counts_after(20, |index| index % 200 == 7).await;
        assert_eq!(all.missing_us, 20 * 5_000);
        assert!(!window.is_bad());
        let (all, window) = counts_after(20, |index| (7..10).contains(&(index % 200))).await;
        assert_eq!((all.missing_us, all.longest_gap_us), (20 * 15_000, 15_000));
        assert!(window.is_bad());
    }

    #[tokio::test(start_paused = true)]
    async fn one_gap_that_stops_the_aim_makes_a_window_bad() {
        let gap = |index| (100..121).contains(&index);
        let (_, window) = counts_after(20, gap).await;
        assert_eq!(window.longest_gap_us, 105_000);
        assert!(window.is_bad());
        // The next window starts from nothing.
        let (all, window) = counts_after(45, gap).await;
        assert_eq!(all.missing_us, 105_000);
        assert!(!window.is_bad());
    }

    fn motion(timestamp: u32) -> DeviceStreamEvent {
        let report = ImuReport {
            timestamp,
            accel: Vector3::zeros(),
            gyro: Vector3::zeros(),
            duration_us: REPORT_US,
        };
        DeviceStreamEvent::Imu(report.into())
    }

    /// The reports pile up while something else holds up the computer, and then come all at once.
    #[tokio::test(start_paused = true)]
    async fn a_computer_that_stops_for_a_moment_is_late_without_missing_anything() {
        let mut health = LinkHealth::new("a test");
        for index in 0..100 {
            health.received(&[motion(index * REPORT_US)]);
            tokio::time::advance(Duration::from_micros(REPORT_US.into())).await;
        }
        tokio::time::advance(Duration::from_millis(80)).await;
        for index in 100..200 {
            health.received(&[motion(index * REPORT_US)]);
        }
        let window = health.window.take().expect("it counts");
        assert_eq!(window.missing_us, 0);
        assert!((79_900..=80_000).contains(&window.latest_us));
        assert!(window.is_bad());
        assert_eq!(health.late_us, 0, "it has caught up");
    }

    #[test]
    fn clocks_that_drift_apart_make_nothing_late() {
        // 50 parts in a million either way, for an hour.
        for handled_after in [999_950, 1_000_050] {
            let worst = (0..3600).fold(0, |before, _| late(before, 1_000_000, handled_after));
            assert_eq!(worst, 0);
        }
    }

    proptest! {
        /// However long each report takes, and whatever holds the next ones up.
        #[test]
        fn a_report_is_as_late_as_it_took_longer_than_the_quickest(
            took in proptest::collection::vec(0_i64..300_000, 1..200),
        ) {
            let report_us = i64::from(REPORT_US);
            let (mut before, mut handled, mut quickest) = (0, 0, i64::MAX);
            for (sent, took) in (0..).step_by(REPORT_US as usize).zip(took) {
                // A later one never overtakes.
                let now = (sent + took).max(handled);
                if sent > 0 {
                    before = late(before, report_us, now - handled);
                }
                handled = now;
                quickest = quickest.min(now - sent);
                let expected = now - sent - quickest;
                let drift = now / DRIFT + 1;
                prop_assert!((before - expected).abs() <= drift, "{before} and not {expected}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn time_on_the_other_link_is_not_missing() {
        let (all, window) = counts_after(20, |index| (100..700).contains(&index)).await;
        assert_eq!(all.missing_us, 0);
        assert!(!window.is_bad());
    }
}
