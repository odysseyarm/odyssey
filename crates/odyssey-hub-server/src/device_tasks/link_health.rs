//! What arrives over a link, what is missing and what is late, for the log. Bad aim can come from the
//! radio, the computer or the maths, and without numbers a log doesn't say which.

use std::fmt;
use std::time::Duration;

use odyssey_protocol::MotionClock;
use tokio::time::Instant;
use tracing::info;

use super::sensor_streams::DeviceStreamEvent;
use super::tracking::MAX_COAST_US;

/// How much is counted together. While something is wrong, each has its line in the log.
const WINDOW: Duration = Duration::from_secs(30);

/// Motion that is handled this much later than usual makes the aim stop for a moment and then jump.
const MAX_LATE: Duration = Duration::from_millis(50);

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
    /// How much later than usual that was, in nanoseconds.
    late_ns: i64,
}

/// The reports since `start`. Its text goes into the log.
struct Counts {
    start: Instant,
    motion_reports: u32,
    frames: u32,
    missing_us: u64,
    longest_gap_us: u32,
    latest_ns: i64,
}

impl LinkHealth {
    pub(super) fn new(link: &'static str) -> Self {
        Self {
            link,
            all: None,
            window: None,
            last_motion: None,
            late_ns: 0,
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
                    let sent_after_us = mean.timestamp.wrapping_sub(last);
                    self.late_ns = late(self.late_ns, sent_after_us, now.duration_since(handled));
                }
            }
            for counts in [&mut self.all, &mut self.window] {
                let counts = counts.get_or_insert_with(Counts::new);
                counts.add(report, gap_us.unwrap_or(0), self.late_ns);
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

/// How many nanoseconds late a report is, if the one before it was `before_ns` late, was sent
/// `sent_after_us` earlier and handled `handled_after` earlier.
///
/// The two clocks have nothing in common, so the quickest report lately counts as on time. What
/// counts as on time gets later as fast as the clocks can drift apart, so a delay that stays is
/// forgiven after a while. That is in nanoseconds, because reports are only milliseconds apart.
fn late(before_ns: i64, sent_after_us: u32, handled_after: Duration) -> i64 {
    let handled_after_ns = handled_after.as_nanos() as i64;
    let drift_ns = handled_after_ns / i64::from(MotionClock::MAX_DRIFT);
    (before_ns + handled_after_ns - i64::from(sent_after_us) * 1000 - drift_ns).max(0)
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
            latest_ns: 0,
        }
    }

    fn add(&mut self, report: &DeviceStreamEvent, gap_us: u32, late_ns: i64) {
        self.motion_reports += u32::from(matches!(report, DeviceStreamEvent::Imu(_)));
        self.frames += u32::from(report.is_frame());
        self.missing_us += u64::from(gap_us);
        self.longest_gap_us = self.longest_gap_us.max(gap_us);
        self.latest_ns = self.latest_ns.max(late_ns);
    }

    /// Whether the aim stopped once, or more than 1% of the motion is missing.
    fn is_bad(&self) -> bool {
        self.longest_gap_us > MAX_COAST_US
            || self.latest_ns > MAX_LATE.as_nanos() as i64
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
            self.latest_ns / 1_000_000,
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
        // What the clocks could have drifted meanwhile is taken off.
        assert_eq!(window.latest_ns / 1_000_000, 77);
        assert!(window.is_bad());
        assert_eq!(health.late_ns, 0, "it has caught up");
    }

    /// The unit's clock is up to 2% off, over a link that takes equally long for every report.
    #[tokio::test(start_paused = true)]
    async fn clocks_that_drift_apart_make_nothing_late() {
        for handled_after_us in [4_900, 4_999, 5_001, 5_100] {
            let mut health = LinkHealth::new("a test");
            for index in 0..12_000 {
                health.received(&[motion(index * REPORT_US)]);
                tokio::time::advance(Duration::from_micros(handled_after_us)).await;
            }
            assert_eq!(health.all.take().expect("it counts").latest_ns, 0);
        }
    }

    proptest! {
        /// However long each report takes, and whatever holds the next ones up. Only what the clocks
        /// could have drifted since the quickest report can be missing.
        #[test]
        fn a_report_is_as_late_as_it_took_longer_than_the_quickest(
            took in proptest::collection::vec(0_u32..300_000, 1..200),
        ) {
            let (mut before_ns, mut handled) = (0, 0);
            let (mut quickest, mut quickest_at) = (u32::MAX, 0);
            for (sent, took) in (0..).step_by(REPORT_US as usize).zip(took) {
                // A later one never overtakes.
                let now = (sent + took).max(handled);
                if sent > 0 {
                    let handled_after = Duration::from_micros((now - handled).into());
                    before_ns = late(before_ns, REPORT_US, handled_after);
                }
                handled = now;
                if now - sent <= quickest {
                    (quickest, quickest_at) = (now - sent, now);
                }
                let expected_ns = i64::from(now - sent - quickest) * 1000;
                let drift_ns = i64::from(now - quickest_at) * 1000 / i64::from(MotionClock::MAX_DRIFT);
                prop_assert!(before_ns <= expected_ns, "{before_ns} and not {expected_ns}");
                prop_assert!(before_ns >= expected_ns - drift_ns, "{before_ns} and not {expected_ns}");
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
