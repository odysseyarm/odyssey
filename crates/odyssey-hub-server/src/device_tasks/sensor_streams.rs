//! A unit's sensor reports, one transfer at a time, and the timers that pause and restart them
//! around register access.

use std::time::Duration;

use futures::stream::{self, BoxStream, StreamExt as _};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::Capabilities;
use odyssey_protocol::{BatteryReport, ImpactReport, ImuBatch, ImuReport, MarkersReport};
use odyssey_usb::device::{MarkerReport, MotionReport, Report, StreamKind, VmDevice};
use tokio::time::{Instant, Sleep, sleep};
use tracing::{debug, info, warn};

use super::connection::streams_refused;
use super::link_health::LinkHealth;

/// A stream that has stopped is retried this often.
pub(super) const STREAMS_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// After the last register access of a batch, wait this long before restarting the streams.
const STREAMS_RESUME_DEBOUNCE: Duration = Duration::from_millis(100);

pub(super) enum DeviceStreamEvent {
    LegacyCombinedMarkers(CombinedMarkersReport),
    Markers(MarkersReport),
    Imu(Motion),
    Impact(ImpactReport),
    Battery(BatteryReport),
}

/// The motion in one message.
pub(crate) struct Motion {
    /// The whole interval as one report, which is what clients get.
    pub(crate) mean: ImuReport,
    /// The same interval as the sensor measured it, for frames taken in the middle of it.
    pub(crate) samples: Vec<ImuReport>,
}

impl From<ImuReport> for Motion {
    fn from(mean: ImuReport) -> Self {
        Self {
            mean,
            samples: vec![mean],
        }
    }
}

impl DeviceStreamEvent {
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Imu(_) => "Imu",
            Self::Impact(_) => "Impact",
            Self::Battery(_) => "Battery",
            Self::LegacyCombinedMarkers(_) => "LegacyCombinedMarkers",
            Self::Markers(_) => "Markers",
        }
    }

    pub(super) fn is_frame(&self) -> bool {
        matches!(self, Self::Markers(_) | Self::LegacyCombinedMarkers(_))
    }
}

/// The sensor streams of one unit's events device.
pub(super) struct SensorStreams {
    transfers: BoxStream<'static, Vec<DeviceStreamEvent>>,
    /// Whether [`Self::transfers`] should be polled. Cleared when the streams are deliberately
    /// stopped or have all ended, and set again by [`Self::start`].
    running: bool,
    /// `None` while they are stopped.
    health: Option<LinkHealth>,
}

impl SensorStreams {
    pub(super) fn stopped() -> Self {
        Self {
            transfers: stream::empty().boxed(),
            running: false,
            health: None,
        }
    }

    /// Starts all sensor streams for a given events device. Streams that fail to start are
    /// logged and skipped. Without markers or motion there is no aim, so nothing runs then (check
    /// [`Self::is_running`]) and all of them have to be started again.
    pub(super) async fn start(events_device: &VmDevice, uuid: [u8; 6]) -> Self {
        if streams_refused(events_device.hello()) {
            debug!("Not starting sensor streams for {uuid:02x?}: its data schema differs");
            return Self::stopped();
        }
        info!("Starting sensor streams for {uuid:02x?}");
        let mut kinds = vec![StreamKind::Markers, StreamKind::Imu, StreamKind::Impact];
        if events_device
            .hello()
            .capabilities
            .contains(Capabilities::BATTERY_STREAM)
        {
            kinds.push(StreamKind::Battery);
        } else {
            debug!("Skipping battery stream for {uuid:02x?}: the unit does not list it");
        }
        let (transfers, failed) = events_device.stream_reports(&kinds).await;
        for (kind, error) in &failed {
            warn!("Failed to start {kind:?} stream for {uuid:02x?}: {error}");
        }
        if failed
            .iter()
            .any(|(kind, _)| matches!(kind, StreamKind::Markers | StreamKind::Imu))
        {
            return Self::stopped();
        }
        Self {
            transfers: transfers
                .map(|reports| reports.into_iter().filter_map(received_event).collect())
                .boxed(),
            running: true,
            health: Some(LinkHealth::new(events_device.link_name())),
        }
    }

    /// Starts the streams while they are polled, so that the caller doesn't wait for a unit that
    /// may be out of reach. They end if they don't start.
    pub(super) fn start_when_polled(events_device: VmDevice, uuid: [u8; 6]) -> Self {
        let health = Some(LinkHealth::new(events_device.link_name()));
        let start = async move { Self::start(&events_device, uuid).await.transfers };
        Self {
            health,
            transfers: stream::once(start).flatten().boxed(),
            running: true,
        }
    }

    pub(super) fn is_running(&self) -> bool {
        self.running
    }

    /// Drops every stream and stops polling until the next [`Self::start`].
    pub(super) fn stop(&mut self) {
        *self = Self::stopped();
    }

    /// The reports of the next transfer, in the order the unit sent them.
    pub(super) async fn next_transfer(&mut self) -> Option<Vec<DeviceStreamEvent>> {
        let reports = self.transfers.next().await?;
        if let Some(health) = &mut self.health {
            health.received(&reports);
        }
        Some(reports)
    }
}

fn received_event(report: Report) -> Option<DeviceStreamEvent> {
    Some(match report {
        Report::Markers(MarkerReport::Current(report)) => DeviceStreamEvent::Markers(report),
        Report::Markers(MarkerReport::Legacy(report)) => {
            DeviceStreamEvent::LegacyCombinedMarkers(report)
        }
        Report::Motion(motion) => DeviceStreamEvent::Imu(received(motion)?),
        Report::Impact(report) => DeviceStreamEvent::Impact(report),
        Report::Battery(report) => DeviceStreamEvent::Battery(report),
        Report::Spots(_) => return None,
    })
}

/// `None` if the report covers no time.
fn received(motion: MotionReport) -> Option<Motion> {
    match motion {
        MotionReport::Mean(report) => Some(report.into()),
        MotionReport::Samples(batch) => Some(Motion {
            mean: mean_of_samples(&batch)?,
            samples: batch.reports().collect(),
        }),
    }
}

/// Sums the samples of `batch`.
pub(crate) fn mean_of_samples(batch: &ImuBatch) -> Option<ImuReport> {
    let mut interval = odyssey_cv::imu::Integrator::starting_at(batch.start());
    for sample in batch.reports() {
        interval.push(sample.timestamp, sample.accel, sample.gyro);
    }
    let motion = interval.finish()?;
    Some(ImuReport {
        timestamp: batch.timestamp,
        accel: motion.accel,
        gyro: motion.gyro,
        duration_us: motion.duration_us,
    })
}

/// Whether the streams are stopped for register access.
#[derive(Clone, Copy)]
enum Pause {
    None,
    /// The handler is still busy with the message that made the last access.
    Access,
    /// The streams come back at this time unless another access comes first.
    Until(Instant),
}

/// Timers that stop and restart a unit's sensor streams.
///
/// Register reads and writes pause the streams once per batch (the firmware cannot serve
/// them while its object loop holds the sensor mutex) and restart them after a debounce.
/// Streams that are not running are retried on a fixed interval.
pub(super) struct StreamRestartTimers {
    pause: Pause,
    pub(super) retry_sleep: std::pin::Pin<Box<Sleep>>,
}

impl StreamRestartTimers {
    pub(super) fn new() -> Self {
        Self {
            pause: Pause::None,
            retry_sleep: Box::pin(sleep(STREAMS_RETRY_INTERVAL)),
        }
    }

    pub(super) fn pause(&mut self) {
        self.pause = Pause::Access;
    }

    pub(super) fn is_paused(&self) -> bool {
        !matches!(self.pause, Pause::None)
    }

    pub(super) fn end_pause(&mut self) {
        self.pause = Pause::None;
    }

    /// When paused streams may start again: once no register access has come for a while. The
    /// handler asks between two messages, so the wait starts when an access has ended.
    pub(super) fn resume_at(&mut self) -> Option<Instant> {
        if matches!(self.pause, Pause::Access) {
            self.pause = Pause::Until(Instant::now() + STREAMS_RESUME_DEBOUNCE);
        }
        match self.pause {
            Pause::Until(at) => Some(at),
            Pause::None | Pause::Access => None,
        }
    }

    pub(super) fn delay_retry(&mut self) {
        self.retry_sleep
            .as_mut()
            .reset(Instant::now() + STREAMS_RETRY_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use nalgebra::Vector3;
    use odyssey_cv::imu::{Integrator, is_saturated};
    use odyssey_protocol::ImuBatcher;

    use super::*;

    const G: f32 = 9.806_65;

    /// A hand that swings and shakes, with a kick of 8 g now and then.
    fn sample(ms: u32) -> (Vector3<f32>, Vector3<f32>) {
        let t = ms as f32 * 1e-3;
        let kick = if ms % 170 < 3 { 8.0 * G } else { 0.0 };
        (
            Vector3::new((9.0 * t).sin(), G, kick + (70.0 * t).cos()),
            Vector3::new(6.0 * (5.0 * t).sin(), (31.0 * t).cos(), 0.013),
        )
    }

    #[test]
    fn a_batch_sums_to_what_the_sensor_measured() {
        let mut batcher = ImuBatcher::default();
        let mut exact = Integrator::starting_at(0);
        let (mut speed_drift, mut angle_drift) = (Vector3::zeros(), Vector3::zeros());
        batcher.push(0, Vector3::zeros(), Vector3::zeros());
        for ms in 1..=12_000 {
            let (accel, gyro) = sample(ms);
            exact.push(ms * 1_000, accel, gyro);
            let Some(batch) = batcher.push(ms * 1_000, accel, gyro) else {
                continue;
            };
            let mean = mean_of_samples(&batch).expect("covers 12 ms");
            let expected = std::mem::replace(&mut exact, Integrator::starting_at(ms * 1_000))
                .finish()
                .expect("covers 12 ms");
            assert_eq!((mean.timestamp, mean.duration_us), (ms * 1_000, 12_000));
            // A tenth of a wire step for each: the carried error spreads over twelve samples.
            let (accel, gyro) = (mean.accel - expected.accel, mean.gyro - expected.gyro);
            assert!(accel.amax() < G / 2048.0 * 0.15, "{accel} at {ms} ms");
            assert!(
                gyro.amax() < 0.0625_f32.to_radians() * 0.15,
                "{gyro} at {ms} ms"
            );
            speed_drift += accel * 0.012;
            angle_drift += gyro * 0.012;
        }
        // Over 12 s without a camera: 0.02 mm/s and two ten-thousandths of a degree. The angle
        // comes from the coning correction, where the rounding meets the turn. It does not grow.
        assert!(speed_drift.amax() < 2e-5, "{speed_drift}");
        assert!(angle_drift.amax().to_degrees() < 2e-4, "{angle_drift}");
    }

    #[test]
    fn a_clipped_sample_still_resets_the_filter() {
        let rate = (524_287.0_f32 / 262.144).to_radians();
        for before in 0..16 {
            let mut batcher = ImuBatcher::default();
            // Leaves a rounding error of every size behind before the clip.
            let still = Vector3::repeat(before as f32 / 256.0).map(f32::to_radians);
            let batch = (0..=12)
                .find_map(|ms| {
                    let gyro = if ms == 6 { Vector3::x() * rate } else { still };
                    batcher.push(ms * 1_000, Vector3::y() * G, gyro)
                })
                .expect("twelve samples fill a batch");
            let mean = mean_of_samples(&batch).expect("covers 12 ms");
            assert!(is_saturated(mean.accel, mean.gyro), "{mean:?}");
        }
    }

    #[test]
    fn a_batch_that_covers_no_time_is_dropped() {
        assert!(received(MotionReport::Samples(ImuBatch::default())).is_none());
    }
}
