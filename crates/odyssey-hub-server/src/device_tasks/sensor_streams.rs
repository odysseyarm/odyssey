//! A unit's sensor report streams, merged into one, and the timers that pause and restart
//! them around register access.

use std::time::Duration;

use futures::stream::{BoxStream, SelectAll, Stream, StreamExt as _};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::Capabilities;
use odyssey_protocol::{BatteryReport, ImpactReport, ImuBatch, ImuReport, MarkersReport};
use odyssey_usb::Result;
use odyssey_usb::device::{MarkerReport, MotionReport, VmDevice};
use tokio::time::{Instant, Sleep, sleep};
use tracing::{debug, info, warn};

use super::connection::streams_refused;

/// A stream that has stopped is retried this often.
pub(super) const STREAMS_RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// After the last register access of a batch, wait this long before restarting the streams.
const STREAMS_RESUME_DEBOUNCE: Duration = Duration::from_millis(100);

/// Stands in for "never fires" while a timer is disarmed.
const DISARMED_TIMER: Duration = Duration::from_secs(3600);

pub(super) enum DeviceStreamEvent {
    LegacyCombinedMarkers(CombinedMarkersReport),
    Markers(MarkersReport),
    Imu(Motion),
    Impact(ImpactReport),
    Battery(BatteryReport),
}

/// The motion over one reporting interval.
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
}

/// The sensor streams of one unit's events device, merged into one tagged stream.
pub(super) struct SensorStreams {
    streams: SelectAll<BoxStream<'static, DeviceStreamEvent>>,
    /// Whether the merged stream should be polled. Cleared when the streams are
    /// deliberately stopped or have all ended, and set again by [`Self::start`].
    running: bool,
}

impl SensorStreams {
    pub(super) fn stopped() -> Self {
        Self {
            streams: SelectAll::new(),
            running: false,
        }
    }

    /// Starts all sensor streams for a given events device. Streams that fail to start are
    /// logged and skipped, so the result can be empty (check [`Self::is_running`]).
    pub(super) async fn start(events_device: &VmDevice, uuid: [u8; 6]) -> Self {
        if streams_refused(events_device.hello()) {
            debug!("Not starting sensor streams for {uuid:02x?}: its data schema differs");
            return Self::stopped();
        }
        info!("start_sensor_streams for {uuid:02x?}");
        let mut streams = SelectAll::new();
        push_stream(
            &mut streams,
            uuid,
            "markers",
            events_device.stream_marker_reports().await,
            |report| match report {
                MarkerReport::Current(report) => DeviceStreamEvent::Markers(report),
                MarkerReport::Legacy(report) => DeviceStreamEvent::LegacyCombinedMarkers(report),
            },
        );
        push_stream(
            &mut streams,
            uuid,
            "IMU",
            events_device
                .stream_motion()
                .await
                .map(|motion| motion.filter_map(async |motion| received(motion))),
            DeviceStreamEvent::Imu,
        );
        push_stream(
            &mut streams,
            uuid,
            "impact",
            events_device.stream_impact().await,
            DeviceStreamEvent::Impact,
        );
        if events_device
            .hello()
            .capabilities
            .contains(Capabilities::BATTERY_STREAM)
        {
            push_stream(
                &mut streams,
                uuid,
                "battery",
                events_device.stream_battery().await,
                DeviceStreamEvent::Battery,
            );
        } else {
            debug!("Skipping battery stream for {uuid:02x?}: the unit does not list it");
        }
        Self {
            running: !streams.is_empty(),
            streams,
        }
    }

    pub(super) fn is_running(&self) -> bool {
        self.running
    }

    /// Drops every stream and stops polling until the next [`Self::start`].
    pub(super) fn stop(&mut self) {
        self.streams = SelectAll::new();
        self.running = false;
    }

    pub(super) async fn next_event(&mut self) -> Option<DeviceStreamEvent> {
        self.streams.next().await
    }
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

fn push_stream<S, Report>(
    streams: &mut SelectAll<BoxStream<'static, DeviceStreamEvent>>,
    uuid: [u8; 6],
    name: &str,
    started: Result<S>,
    wrap: fn(Report) -> DeviceStreamEvent,
) where
    S: Stream<Item = Report> + Send + 'static,
    Report: 'static,
{
    match started {
        Ok(stream) => {
            info!("{name} stream started for {uuid:02x?}");
            streams.push(stream.map(wrap).boxed());
        }
        Err(e) => warn!("Failed to start {name} stream for {uuid:02x?}: {e}"),
    }
}

/// Timers that stop and restart a unit's sensor streams.
///
/// Register reads and writes pause the streams once per batch (the firmware cannot serve
/// them while its object loop holds the sensor mutex) and restart them after a debounce.
/// Streams that are not running are retried on a fixed interval.
pub(super) struct StreamRestartTimers {
    /// Streams were stopped for register access and have not been restarted yet.
    pub(super) paused: bool,
    pub(super) resume_sleep: std::pin::Pin<Box<Sleep>>,
    pub(super) resume_armed: bool,
    pub(super) retry_sleep: std::pin::Pin<Box<Sleep>>,
}

impl StreamRestartTimers {
    pub(super) fn new() -> Self {
        Self {
            paused: false,
            resume_sleep: Box::pin(sleep(DISARMED_TIMER)),
            resume_armed: false,
            retry_sleep: Box::pin(sleep(STREAMS_RETRY_INTERVAL)),
        }
    }

    /// Restarts the debounce: streams come back once no register access arrives for a while.
    /// A no-op unless the streams are paused.
    pub(super) fn arm_resume(&mut self) {
        if self.paused {
            self.resume_sleep
                .as_mut()
                .reset(Instant::now() + STREAMS_RESUME_DEBOUNCE);
            self.resume_armed = true;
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
        batcher.push(0, Vector3::zeros(), Vector3::zeros(), 100);
        for ms in 1..=10_000 {
            let (accel, gyro) = sample(ms);
            exact.push(ms * 1_000, accel, gyro);
            let Some(batch) = batcher.push(ms * 1_000, accel, gyro, 100) else {
                continue;
            };
            let mean = mean_of_samples(&batch).expect("covers 10 ms");
            let expected = std::mem::replace(&mut exact, Integrator::starting_at(ms * 1_000))
                .finish()
                .expect("covers 10 ms");
            assert_eq!((mean.timestamp, mean.duration_us), (ms * 1_000, 10_000));
            // A tenth of a wire step for each: the carried error spreads over ten samples.
            let (accel, gyro) = (mean.accel - expected.accel, mean.gyro - expected.gyro);
            assert!(accel.amax() < G / 2048.0 * 0.15, "{accel} at {ms} ms");
            assert!(
                gyro.amax() < 0.0625_f32.to_radians() * 0.15,
                "{gyro} at {ms} ms"
            );
            speed_drift += accel * 0.01;
            angle_drift += gyro * 0.01;
        }
        // Over 10 s without a camera: 0.02 mm/s and a ten-thousandth of a degree.
        assert!(speed_drift.amax() < 2e-5, "{speed_drift}");
        assert!(angle_drift.amax().to_degrees() < 1e-4, "{angle_drift}");
    }

    #[test]
    fn a_clipped_sample_still_resets_the_filter() {
        let rate = (524_287.0_f32 / 262.144).to_radians();
        for before in 0..16 {
            let mut batcher = ImuBatcher::default();
            // Leaves a rounding error of every size behind before the clip.
            let still = Vector3::repeat(before as f32 / 256.0).map(f32::to_radians);
            let batch = (0..=10)
                .find_map(|ms| {
                    let gyro = if ms == 6 { Vector3::x() * rate } else { still };
                    batcher.push(ms * 1_000, Vector3::y() * G, gyro, 100)
                })
                .expect("ten samples of 1 ms fill 10 ms");
            let mean = mean_of_samples(&batch).expect("covers 10 ms");
            assert!(is_saturated(mean.accel, mean.gyro), "{mean:?}");
        }
    }

    #[test]
    fn a_batch_that_covers_no_time_is_dropped() {
        assert!(received(MotionReport::Samples(ImuBatch::default())).is_none());
    }
}
