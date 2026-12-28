//! What arrives over a link and what is missing, for the log. Bad aim can come from the radio, the
//! computer or the maths, and without numbers a log doesn't say which.

use std::fmt;
use std::time::Duration;

use tokio::time::Instant;
use tracing::info;

use super::sensor_streams::DeviceStreamEvent;
use super::tracking::MAX_COAST_US;

/// How much is counted together. While something is wrong, each has its line in the log.
const WINDOW: Duration = Duration::from_secs(30);

/// Bluetooth ends a link that is silent for this long. A longer gap is time in which the unit sent
/// over its other link.
const MAX_GAP_US: u32 = 2_000_000;

/// Counts the reports that a unit sends over one link. Logs a window with much motion missing, and
/// the sum when it is dropped.
pub(super) struct LinkHealth {
    link: &'static str,
    /// Both start with a report, because a link can be kept for later without any.
    all: Option<Counts>,
    window: Option<Counts>,
    /// The end of the last motion report, on the unit's clock.
    last_motion: Option<u32>,
}

/// The reports since `start`. Its text goes into the log.
struct Counts {
    start: Instant,
    motion_reports: u32,
    frames: u32,
    missing_us: u64,
    longest_gap_us: u32,
}

impl LinkHealth {
    pub(super) fn new(link: &'static str) -> Self {
        Self {
            link,
            all: None,
            window: None,
            last_motion: None,
        }
    }

    /// Takes in the reports of one transfer.
    pub(super) fn received(&mut self, reports: &[DeviceStreamEvent]) {
        for report in reports {
            let gap_us = match report {
                DeviceStreamEvent::Imu(motion) => {
                    let mean = &motion.mean;
                    let last = self.last_motion.replace(mean.timestamp);
                    let start = mean.timestamp.wrapping_sub(mean.duration_us);
                    last.map(|last| start.wrapping_sub(last))
                        .filter(|gap_us| *gap_us <= MAX_GAP_US)
                }
                _ => None,
            };
            for counts in [&mut self.all, &mut self.window] {
                counts
                    .get_or_insert_with(Counts::new)
                    .add(report, gap_us.unwrap_or(0));
            }
        }
        let window = self
            .window
            .take_if(|window| window.start.elapsed() >= WINDOW);
        if let Some(window) = window
            && window.is_bad()
        {
            info!("Motion is missing over {}: {window}", self.link);
        }
    }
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
        }
    }

    fn add(&mut self, report: &DeviceStreamEvent, gap_us: u32) {
        self.motion_reports += u32::from(matches!(report, DeviceStreamEvent::Imu(_)));
        self.frames += u32::from(report.is_frame());
        self.missing_us += u64::from(gap_us);
        self.longest_gap_us = self.longest_gap_us.max(gap_us);
    }

    /// Whether the aim stopped once, or more than 1% of the motion is missing.
    fn is_bad(&self) -> bool {
        self.longest_gap_us > MAX_COAST_US
            || u128::from(self.missing_us) * 100 > self.start.elapsed().as_micros()
    }
}

impl fmt::Display for Counts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.start.elapsed().as_secs_f64();
        write!(
            f,
            "in {seconds:.0} s, {:.0} motion reports and {:.0} camera frames a second, {} ms of \
             motion missing, {} ms at most at a time",
            f64::from(self.motion_reports) / seconds,
            f64::from(self.frames) / seconds,
            self.missing_us / 1000,
            self.longest_gap_us / 1000,
        )
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::Vector3;
    use odyssey_protocol::ImuReport;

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
                let report = ImuReport {
                    timestamp: (u32::MAX - 1_000_000).wrapping_add(index * REPORT_US),
                    accel: Vector3::zeros(),
                    gyro: Vector3::zeros(),
                    duration_us: REPORT_US,
                };
                health.received(&[DeviceStreamEvent::Imu(report.into())]);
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
             0 ms at most at a time"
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

    #[tokio::test(start_paused = true)]
    async fn time_on_the_other_link_is_not_missing() {
        let (all, window) = counts_after(20, |index| (100..700).contains(&index)).await;
        assert_eq!(all.missing_us, 0);
        assert!(!window.is_bad());
    }
}
