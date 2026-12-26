//! IMU samples at the sensor's own rate, in fixed point, and the grouping of them into messages.

use fixed::traits::{Fixed, FromFixed as _};
use fixed::types::{I5F11, I12F4};
use nalgebra::Vector3;
use odyssey_protocol_macros::protocol_type;

use crate::ImuReport;

/// Standard gravity in m/s², which converts readings in g.
const STANDARD_GRAVITY: f32 = 9.806_65;

/// Samples a batch holds. With every axis at its longest encoding, a full batch still fits one
/// relayed transfer.
const MAX_SAMPLES: usize = 12;

/// One IMU sample: the means over the time since the sample before it.
///
/// Readings are in the sensors' own units, because full scale and step then fit 16 bits
/// exactly. [`ImuBatch::reports`] converts them to m/s² and rad/s.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImuSample {
    /// Acceleration in g, up to ±16 g in steps of 1/2048 g.
    pub accel_g: [I5F11; 3],
    /// Rotation rate in °/s, up to ±2048 °/s in steps of 1/16 °/s.
    pub gyro_dps: [I12F4; 3],
}

/// Consecutive IMU samples that cover one reporting interval.
///
/// The samples split `duration_us` evenly. The last one ends at `timestamp`. Both times are in
/// microseconds of the sensor's clock, and `timestamp` wraps.
///
/// The [crate documentation](crate) links the report streaming design.
///
/// Since: Unreleased.
#[protocol_type(no_cbor)]
#[cfg_attr(feature = "pyo3", pyo3::pyclass)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImuBatch {
    /// End of the last sample.
    pub timestamp: u32,
    /// Time that all samples cover together.
    pub duration_us: u32,
    /// Samples in measurement order.
    pub samples: crate::List<ImuSample, MAX_SAMPLES>,
}

impl ImuBatch {
    /// Returns the time at which the first sample starts.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn start(&self) -> u32 {
        self.timestamp.wrapping_sub(self.duration_us)
    }

    /// Returns each sample as a report in m/s² and rad/s with its own time span.
    ///
    /// Since: Unreleased.
    pub fn reports(&self) -> impl ExactSizeIterator<Item = ImuReport> + '_ {
        let count = self.samples.len() as u64;
        // Offsets from the start, so that the spans add up to the whole duration.
        let end = move |sample: usize| {
            (u64::from(self.duration_us) * sample as u64 / count.max(1)) as u32
        };
        self.samples.iter().enumerate().map(move |(i, sample)| {
            let accel = sample.accel_g.map(f32::from_fixed);
            let gyro = sample.gyro_dps.map(f32::from_fixed);
            ImuReport {
                timestamp: self.start().wrapping_add(end(i + 1)),
                accel: Vector3::from(accel) * STANDARD_GRAVITY,
                gyro: Vector3::from(gyro).map(f32::to_radians),
                duration_us: end(i + 1) - end(i),
            }
        })
    }

    /// Returns the samples of `self` followed by those of `next`.
    ///
    /// Returns `None` unless `next` starts where `self` ends, samples at the same pace, and fits.
    pub(crate) fn join(&self, next: &Self) -> Option<Self> {
        if next.start() != self.timestamp || !self.has_pace(next.duration_us, next.samples.len()) {
            return None;
        }
        let mut samples = self.samples.0.clone();
        samples.extend_from_slice(&next.samples).ok()?;
        Some(Self {
            timestamp: next.timestamp,
            duration_us: self.duration_us.checked_add(next.duration_us)?,
            samples: samples.into(),
        })
    }

    /// Whether `count` samples over `duration_us` are spaced like these, to an eighth of a
    /// sample. Only then does the even split place every sample in the right spot.
    fn has_pace(&self, duration_us: u32, count: usize) -> bool {
        let own = u64::from(self.duration_us) * count as u64;
        let other = u64::from(duration_us) * self.samples.len() as u64;
        own.abs_diff(other) <= own / 8
    }
}

/// Groups IMU samples into an [`ImuBatch`] per reporting interval.
///
/// Rounding to the wire's steps carries each error into the next sample. The errors cancel in
/// the sum, so integrating the samples does not drift.
///
/// Since: Unreleased.
#[derive(Clone, Debug, Default)]
pub struct ImuBatcher {
    previous: Option<u32>,
    batch: ImuBatch,
    accel_error: [f32; 3],
    gyro_error: [f32; 3],
}

impl ImuBatcher {
    /// Adds the sample that ends at `timestamp`: mean acceleration in m/s² and mean rotation
    /// rate in rad/s since the sample before it.
    ///
    /// Returns a batch once it covers `1 / report_hz` as closely as whole samples allow, or is
    /// full. A sample that arrives late starts a new batch, and the batch before it is returned.
    /// The first sample only starts the clock.
    ///
    /// Since: Unreleased.
    ///
    /// # Panics
    ///
    /// Panics if a reading is NaN.
    pub fn push(
        &mut self,
        timestamp: u32,
        accel: Vector3<f32>,
        gyro: Vector3<f32>,
        report_hz: u16,
    ) -> Option<ImuBatch> {
        let step = timestamp.wrapping_sub(self.previous.replace(timestamp)?);
        let late = (!self.batch.has_pace(step, 1)).then(|| core::mem::take(&mut self.batch));
        let accel_g = accel / STANDARD_GRAVITY;
        let gyro_dps = gyro.map(f32::to_degrees);
        let sample = ImuSample {
            accel_g: round(accel_g, &mut self.accel_error),
            gyro_dps: round(gyro_dps, &mut self.gyro_error),
        };
        self.batch.timestamp = timestamp;
        self.batch.duration_us = self.batch.duration_us.saturating_add(step);
        let full = match self.batch.samples.0.push(sample) {
            Ok(()) => self.batch.samples.0.is_full(),
            Err(_full) => unreachable!("a full batch is taken at once"),
        };
        let interval = 1_000_000 / u32::from(report_hz.max(1));
        let due = self.batch.duration_us.saturating_add(step / 2) >= interval;
        if late.is_none() && (full || due) {
            return Some(core::mem::take(&mut self.batch));
        }
        late
    }

    /// Returns the samples that no batch has carried yet, or `None` if there are none. The next
    /// sample starts a new batch.
    ///
    /// A tracker sends them right before a camera frame. The host can only use a frame once it
    /// has the motion up to that frame.
    ///
    /// Since: Unreleased.
    pub fn take(&mut self) -> Option<ImuBatch> {
        (!self.batch.samples.is_empty()).then(|| core::mem::take(&mut self.batch))
    }
}

/// Rounds a reading to the steps of `F`, together with the `error` that the sample before it
/// left, and leaves its own.
fn round<F: Fixed>(reading: Vector3<f32>, error: &mut [f32; 3]) -> [F; 3] {
    core::array::from_fn(|axis| {
        let exact = reading[axis] + error[axis];
        let rounded = F::saturating_from_num(exact);
        let half_step = F::DELTA.to_num::<f32>() / 2.0;
        // A clipped reading can lie outside the range. That excess is not a rounding error.
        error[axis] = (exact - rounded.to_num::<f32>()).clamp(-half_step, half_step);
        rounded
    })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::*;
    use crate::v1::UnitMsg;

    const START: u32 = u32::MAX - 4_500;

    /// Pushes `count` samples of one reading, `step` µs apart, after a clock that wraps.
    fn batches(
        batcher: &mut ImuBatcher,
        count: u32,
        step: u32,
        report_hz: u16,
        reading: (Vector3<f32>, Vector3<f32>),
    ) -> Vec<ImuBatch> {
        (0..=count)
            .filter_map(|i| {
                let timestamp = START.wrapping_add(i * step);
                batcher.push(timestamp, reading.0, reading.1, report_hz)
            })
            .collect()
    }

    fn still() -> (Vector3<f32>, Vector3<f32>) {
        (Vector3::new(0.0, 0.0, STANDARD_GRAVITY), Vector3::zeros())
    }

    #[test]
    fn a_batch_covers_the_reporting_interval_as_closely_as_samples_allow() {
        for (step, report_hz, samples) in [
            (1_000, 100, 10),
            (1_000, 200, 5),
            (1_000, 1_000, 1),
            (8_333, 100, 1),
            (10_000, 100, 1),
            // An ATS VM.
            (1_250, 100, 8),
            // Slower than a full batch.
            (1_000, 50, MAX_SAMPLES),
            (1_000, 0, MAX_SAMPLES),
        ] {
            let sent = batches(
                &mut ImuBatcher::default(),
                3 * samples as u32,
                step,
                report_hz,
                still(),
            );
            let case = std::format!("{step} µs samples at {report_hz} Hz");
            assert_eq!(sent.len(), 3, "{case}");
            let mut start = START;
            for batch in &sent {
                assert_eq!(batch.samples.len(), samples, "{case}");
                assert_eq!(batch.start(), start, "{case}");
                assert_eq!(batch.duration_us, samples as u32 * step, "{case}");
                start = batch.timestamp;
            }
        }
    }

    #[test]
    fn samples_become_reports_that_cover_the_batch_without_gaps() {
        let reading = (
            Vector3::new(9.0, -40.0, 0.5),
            Vector3::new(3.0, -0.25, 34.0),
        );
        let [batch] = batches(&mut ImuBatcher::default(), 3, 8_333, 40, reading)
            .try_into()
            .expect("one batch");
        // 24999 µs in three spans, plus one so that they cannot be equal.
        let batch = ImuBatch {
            duration_us: batch.duration_us + 1,
            ..batch
        };
        let mut end = batch.start();
        for report in batch.reports() {
            end = end.wrapping_add(report.duration_us);
            assert_eq!(report.timestamp, end);
            assert!((report.accel - reading.0).amax() < STANDARD_GRAVITY / 2048.0);
            assert!((report.gyro - reading.1).amax() < 0.0625_f32.to_radians());
        }
        assert_eq!(batch.reports().len(), 3);
        assert_eq!(end, batch.timestamp);
        assert_eq!(ImuBatch::default().reports().count(), 0);
    }

    #[test]
    fn rounding_does_not_add_up_to_drift() {
        // Readings that sit between two steps, for 10 s.
        let reading = (
            Vector3::new(0.000_2, 0.7, 1.000_1) * STANDARD_GRAVITY,
            Vector3::new(0.02, -0.03, 12.34).map(f32::to_radians),
        );
        let (mut speed, mut angle) = (Vector3::<f64>::zeros(), Vector3::<f64>::zeros());
        for batch in batches(&mut ImuBatcher::default(), 10_000, 1_000, 100, reading) {
            for report in batch.reports() {
                let seconds = f64::from(report.duration_us) * 1e-6;
                speed += report.accel.cast::<f64>() * seconds;
                angle += report.gyro.cast::<f64>() * seconds;
            }
        }
        let speed_error = (speed - reading.0.cast::<f64>() * 10.0).amax();
        let angle_error = (angle - reading.1.cast::<f64>() * 10.0).amax().to_degrees();
        // One step held for one sample. Without the carry, half a step for the whole time.
        assert!(speed_error < 1e-5, "{speed_error} m/s");
        assert!(angle_error < 1e-4, "{angle_error}°");
    }

    #[test]
    fn clipped_readings_stay_recognizable_and_leave_no_error_behind() {
        // The largest counts of the ICM-42688-P and the BMI270, and the LSM6DSV320X's past its
        // nominal ±2000 °/s.
        for (accel_g, gyro_dps) in [
            (524_287.0 / 32_768.0, 524_287.0 / 262.144),
            (-16.0, -2_000.0),
            (32_767.0 * 0.488e-3, 32_767.0 * 0.07),
            (32_767.0 / 2_048.0, 32_767.0 / 16.384),
        ] {
            // Leaves a rounding error of every size behind before the clip.
            for before in 0..16 {
                let mut batcher = ImuBatcher::default();
                let rate = Vector3::repeat(before as f32 / 256.0).map(f32::to_radians);
                batches(&mut batcher, 1, 1_000, 1_000, (rate, rate));
                let clipped = (
                    Vector3::repeat(accel_g) * STANDARD_GRAVITY,
                    Vector3::repeat(gyro_dps).map(f32::to_radians),
                );
                for sample in 2..100 {
                    let batch = batcher
                        .push(
                            START.wrapping_add(sample * 1_000),
                            clipped.0,
                            clipped.1,
                            1_000,
                        )
                        .expect("one sample per batch");
                    let report = batch.reports().next().expect("one sample");
                    assert!(report.accel.amin() > 15.98 * STANDARD_GRAVITY);
                    assert!(report.gyro.amin() > 1999.9_f32.to_radians());
                }
                let (accel, gyro) = still();
                let batch = batcher
                    .push(START.wrapping_add(100_000), accel, gyro, 1_000)
                    .expect("one sample per batch");
                let report = batch.reports().next().expect("one sample");
                assert!((report.accel - accel).amax() <= STANDARD_GRAVITY / 2048.0);
                assert!((report.gyro - gyro).amax() <= 0.0625_f32.to_radians());
            }
        }
    }

    #[test]
    fn a_late_sample_does_not_shift_the_ones_before_it() {
        let mut batcher = ImuBatcher::default();
        let (accel, gyro) = still();
        let mut sent = Vec::new();
        for timestamp in [0, 1_000, 2_000, 5_000, 6_000, 7_000] {
            sent.extend(batcher.push(timestamp, accel, gyro, 100));
        }
        let spans: Vec<_> = sent
            .iter()
            .map(|batch| (batch.start(), batch.timestamp, batch.samples.len()))
            .collect();
        assert_eq!(spans, [(0, 2_000, 2), (2_000, 5_000, 1)]);
    }

    #[test]
    fn a_frame_takes_the_motion_so_far_without_leaving_a_gap() {
        let mut batcher = ImuBatcher::default();
        let (accel, gyro) = still();
        assert_eq!(batcher.take(), None);
        let mut spans = Vec::new();
        for ms in 0..=20 {
            let sent = batcher.push(START.wrapping_add(ms * 1_000), accel, gyro, 100);
            spans.extend(sent.map(|batch| (batch.start(), batch.timestamp)));
            // Frames after 4 and 5 ms, then none until the timer sends what there is.
            if ms == 4 || ms == 5 {
                let taken = batcher.take().expect("samples since the last message");
                assert_eq!(batcher.take(), None);
                spans.push((taken.start(), taken.timestamp));
            }
        }
        let at = |ms: u32| START.wrapping_add(ms * 1_000);
        assert_eq!(
            spans,
            [(at(0), at(4)), (at(4), at(5)), (at(5), at(15))],
            "ten more samples after the last frame, and no gaps"
        );
    }

    #[test]
    fn queued_batches_join_while_they_continue_each_other_and_fit() {
        let mut queued = batches(&mut ImuBatcher::default(), 15, 1_000, 200, still())
            .into_iter()
            .map(UnitMsg::ImuBatch);
        let (first, second, third) = (
            queued.next().expect("first"),
            queued.next().expect("second"),
            queued.next().expect("third"),
        );
        let joined = first.join_imu(&second).expect("ten samples fit");
        let UnitMsg::ImuBatch(batch) = &joined else {
            panic!("batches join into a batch");
        };
        assert_eq!(batch.start(), START);
        assert_eq!((batch.duration_us, batch.samples.len()), (10_000, 10));
        assert!(joined.join_imu(&third).is_none(), "fifteen do not fit");
        assert!(first.join_imu(&third).is_none(), "a gap between them");

        let slower = UnitMsg::ImuBatch(ImuBatch {
            timestamp: batch.timestamp.wrapping_add(10_000),
            duration_us: 10_000,
            samples: heapless::Vec::from_slice(&batch.samples[..1])
                .expect("fits")
                .into(),
        });
        assert!(joined.join_imu(&slower).is_none(), "another pace");
        let mean = UnitMsg::ImuReport(ImuReport::default());
        assert!(first.join_imu(&mean).is_none(), "not a batch");
        assert!(mean.join_imu(&first).is_none(), "not a batch");
    }
}
