#![cfg(feature = "serde")]

use fixed::types::{I5F11, I12F4};
use nalgebra::{Point2, Vector3};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::{
    BLE_SDU, Channel, DONGLE_TX, DongleToHost, MAX_RELAYED_TRANSFER, UnitMsg,
};
use odyssey_protocol::{ImuBatch, ImuReport, ImuSample, List, MarkersReport, SparseMarkersReport};
use serde::Serialize;

fn report(timestamp: u32) -> ImuReport {
    ImuReport {
        timestamp,
        accel: Vector3::new(1.0, -2.0, 0.5),
        gyro: Vector3::new(-1.0, 2.0, -0.5),
        duration_us: 10_000,
    }
}

fn encoded_len(value: &impl Serialize) -> usize {
    postcard::to_stdvec(value).expect("encodes").len()
}

#[test]
fn compact_sensor_payload_budgets_stay_within_ble_sdu() {
    let imu = report(1_000_000);
    assert_eq!(encoded_len(&imu), 29);

    let sparse = SparseMarkersReport {
        timestamp: u32::MAX,
        mask: 0x8421,
        points: List(
            heapless::Vec::from_slice(&[
                Point2::new(100, 200),
                Point2::new(300, 400),
                Point2::new(500, 600),
                Point2::new(700, 800),
            ])
            .expect("four points fit"),
        ),
    };
    assert_eq!(encoded_len(&sparse), 24);

    let dense = MarkersReport {
        timestamp: u32::MAX,
        points: std::array::from_fn(|i| Point2::new(100 + i as u16, 200 + i as u16)),
    };
    assert_eq!(encoded_len(&dense), 53);

    let combined = CombinedMarkersReport {
        timestamp: u32::MAX,
        nf_points: dense.points,
        wf_points: dense.points,
    };
    assert_eq!(encoded_len(&combined), 101);
}

/// A batch whose samples all hold one reading, `accel` in steps of 1/2048 g and `gyro` in steps
/// of 1/16 °/s.
fn batch(samples: usize, accel: i16, gyro: i16) -> ImuBatch {
    let sample = ImuSample {
        accel_g: [I5F11::from_bits(accel); 3],
        gyro_dps: [I12F4::from_bits(gyro); 3],
    };
    ImuBatch {
        timestamp: u32::MAX,
        duration_us: samples as u32 * 1_000,
        samples: List(std::iter::repeat_n(sample, samples).collect()),
    }
}

#[test]
fn a_full_batch_of_the_longest_samples_fits_a_relay() {
    // Twelve samples are the most a batch holds.
    for (samples, accel, gyro, inner, outer) in [
        (12, i16::MIN, i16::MIN, 227, 239),
        // The usual message, held still at 1 g on every axis and then shaken.
        (10, 2_048, 8, 100, 110),
        (10, i16::MAX, i16::MAX, 191, 203),
    ] {
        let message = UnitMsg::ImuBatch(batch(samples, accel, gyro));
        let mut buffer = [0; BLE_SDU];
        let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER);
        writer.push(&message).expect("the batch fits a relay");
        let frame = writer.finish();
        assert_eq!((frame.len(), relay_size(frame)), (inner, outer));
    }
}

#[test]
fn a_frame_and_its_motion_fit_one_relay() {
    let markers = SparseMarkersReport {
        timestamp: u32::MAX,
        mask: 0x8421,
        points: List(
            [[100, 200], [300, 400], [500, 600], [700, 800]]
                .map(Point2::from)
                .into_iter()
                .collect(),
        ),
    };
    // Six samples at the most between two frames at 180 a second.
    for (accel, gyro, inner, outer) in [(2_048, 8, 90, 100), (i16::MAX, i16::MAX, 144, 156)] {
        let mut buffer = [0; BLE_SDU];
        let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER);
        for message in [
            UnitMsg::ImuBatch(batch(6, accel, gyro)),
            UnitMsg::SparseMarkersReport(markers.clone()),
        ] {
            writer.push(&message).expect("both fit a relay");
        }
        let transfer = writer.finish();
        assert_eq!((transfer.len(), relay_size(transfer)), (inner, outer));
    }
}

#[test]
fn individual_sensor_frame_and_relay_outer_envelope_have_separate_budgets() {
    let messages = [
        (UnitMsg::ImuReport(report(1_000_000)), 31, 41),
        (
            UnitMsg::MarkersReport(MarkersReport {
                timestamp: u32::MAX,
                points: std::array::from_fn(|i| Point2::new(100 + i as u16, 200 + i as u16)),
            }),
            55,
            65,
        ),
        (
            UnitMsg::SparseMarkersReport(SparseMarkersReport {
                timestamp: u32::MAX,
                mask: 0x8421,
                points: List(
                    heapless::Vec::from_slice(&[
                        Point2::new(100, 200),
                        Point2::new(300, 400),
                        Point2::new(500, 600),
                        Point2::new(700, 800),
                    ])
                    .expect("four points fit"),
                ),
            }),
            26,
            36,
        ),
    ];
    for (message, inner, outer) in messages {
        let mut buffer = [0; DONGLE_TX];
        let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER);
        writer.push(&message).expect("sensor frame fits");
        let frame = writer.finish();
        assert_eq!(frame.len(), inner, "{message:?}");
        assert_eq!(relay_size(frame), outer, "{message:?}");
    }
}

fn relay_size(transfer: &[u8]) -> usize {
    let message = DongleToHost::Relay {
        unit: [1; 6],
        channel: Channel::Data,
        bytes: List(heapless::Vec::from_slice(transfer).expect("relay payload fits")),
    };
    let mut buffer = [0; DONGLE_TX];
    let mut writer = Writer::new(&mut buffer, DONGLE_TX);
    writer.push(&message).expect("relay envelope fits");
    writer.len()
}
