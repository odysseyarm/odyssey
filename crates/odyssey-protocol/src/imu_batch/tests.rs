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
    reading: (Vector3<f32>, Vector3<f32>),
) -> Vec<ImuBatch> {
    (0..=count)
        .filter_map(|i| {
            let timestamp = START.wrapping_add(i * step);
            batcher.push(timestamp, reading.0, reading.1)
        })
        .collect()
}

fn still() -> (Vector3<f32>, Vector3<f32>) {
    (Vector3::new(0.0, 0.0, STANDARD_GRAVITY), Vector3::zeros())
}

#[test]
fn full_batches_follow_each_other_without_gaps() {
    for step in [1_000, 1_250] {
        let count = 3 * MAX_SAMPLES as u32;
        let sent = batches(&mut ImuBatcher::default(), count, step, still());
        assert_eq!(sent.len(), 3, "{step} µs");
        let mut start = START;
        for batch in &sent {
            assert_eq!(batch.samples.len(), MAX_SAMPLES, "{step} µs");
            assert_eq!(batch.start(), start, "{step} µs");
            assert_eq!(batch.duration_us, MAX_SAMPLES as u32 * step, "{step} µs");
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
    let mut batcher = ImuBatcher::default();
    assert_eq!(
        batches(&mut batcher, 3, 8_333, reading),
        [] as [ImuBatch; 0]
    );
    let batch = batcher.take().expect("three samples");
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
    // Readings that sit between two steps, for 12 s.
    let reading = (
        Vector3::new(0.000_2, 0.7, 1.000_1) * STANDARD_GRAVITY,
        Vector3::new(0.02, -0.03, 12.34).map(f32::to_radians),
    );
    let (mut speed, mut angle) = (Vector3::<f64>::zeros(), Vector3::<f64>::zeros());
    for batch in batches(&mut ImuBatcher::default(), 12_000, 1_000, reading) {
        for report in batch.reports() {
            let seconds = f64::from(report.duration_us) * 1e-6;
            speed += report.accel.cast::<f64>() * seconds;
            angle += report.gyro.cast::<f64>() * seconds;
        }
    }
    let speed_error = (speed - reading.0.cast::<f64>() * 12.0).amax();
    let angle_error = (angle - reading.1.cast::<f64>() * 12.0).amax().to_degrees();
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
            batches(&mut batcher, 1, 1_000, (rate, rate));
            batcher.take();
            let clipped = (
                Vector3::repeat(accel_g) * STANDARD_GRAVITY,
                Vector3::repeat(gyro_dps).map(f32::to_radians),
            );
            for sample in 2..100 {
                batcher.push(START.wrapping_add(sample * 1_000), clipped.0, clipped.1);
                let batch = batcher.take().expect("one sample");
                let report = batch.reports().next().expect("one sample");
                assert!(report.accel.amin() > 15.98 * STANDARD_GRAVITY);
                assert!(report.gyro.amin() > 1999.9_f32.to_radians());
            }
            let (accel, gyro) = still();
            batcher.push(START.wrapping_add(100_000), accel, gyro);
            let batch = batcher.take().expect("one sample");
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
        sent.extend(batcher.push(timestamp, accel, gyro));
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
        let sent = batcher.push(START.wrapping_add(ms * 1_000), accel, gyro);
        spans.extend(sent.map(|batch| (batch.start(), batch.timestamp)));
        // Frames after 4 and 5 ms, then none until the batch is full.
        if ms == 4 || ms == 5 {
            let taken = batcher.take().expect("samples since the last message");
            assert_eq!(batcher.take(), None);
            spans.push((taken.start(), taken.timestamp));
        }
    }
    let at = |ms: u32| START.wrapping_add(ms * 1_000);
    assert_eq!(
        spans,
        [(at(0), at(4)), (at(4), at(5)), (at(5), at(17))],
        "a full batch after the last frame, and no gaps"
    );
}

#[test]
fn queued_batches_join_while_they_continue_each_other_and_fit() {
    let mut batcher = ImuBatcher::default();
    let (accel, gyro) = still();
    batcher.push(START, accel, gyro);
    let [first, second, third] = [0, 5, 10].map(|before| {
        for ms in 1..=5 {
            batcher.push(START.wrapping_add((before + ms) * 1_000), accel, gyro);
        }
        UnitMsg::ImuBatch(batcher.take().expect("five samples"))
    });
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
