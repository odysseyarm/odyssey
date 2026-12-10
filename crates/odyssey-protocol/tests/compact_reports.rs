#![cfg(feature = "serde")]

use nalgebra::{Point2, Vector3};
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::frame::Writer;
use odyssey_protocol::v1::{
    BLE_SDU, Channel, DONGLE_TX, DongleToHost, MAX_RELAYED_TRANSFER, UnitMsg,
};
use odyssey_protocol::{AccelBatch, AccelReport, List, MarkersReport, SparseMarkersReport};
use serde::Serialize;

fn report(timestamp: u32) -> AccelReport {
    AccelReport {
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

    let full_batch = AccelBatch {
        reports: List(
            heapless::Vec::from_slice(&[
                report(1_000_000),
                report(1_000_001),
                report(1_000_002),
                report(1_000_003),
                report(1_000_004),
                report(1_000_005),
                report(1_000_006),
                report(1_000_007),
            ])
            .expect("eight reports fit"),
        ),
    };
    assert_eq!(encoded_len(&full_batch), 233);

    let sparse = SparseMarkersReport {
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
    assert_eq!(encoded_len(&sparse), 19);

    let dense = MarkersReport {
        points: std::array::from_fn(|i| Point2::new(100 + i as u16, 200 + i as u16)),
    };
    assert_eq!(encoded_len(&dense), 48);

    let combined = CombinedMarkersReport {
        nf_points: dense.points,
        wf_points: dense.points,
    };
    assert_eq!(encoded_len(&combined), 96);
}

#[test]
fn sensor_frame_budget_keeps_one_full_batch_on_ble_and_relay_links() {
    let full_batch = AccelBatch {
        reports: List(
            heapless::Vec::from_slice(&[
                report(1_000_000),
                report(1_000_001),
                report(1_000_002),
                report(1_000_003),
                report(1_000_004),
                report(1_000_005),
                report(1_000_006),
                report(1_000_007),
            ])
            .expect("eight reports fit"),
        ),
    };
    let message = UnitMsg::AccelBatch(full_batch);
    let mut buffer = [0; BLE_SDU];
    let mut writer = Writer::new(&mut buffer, MAX_RELAYED_TRANSFER);
    writer.push(&message).expect("full batch fits a relay");
    let frame = writer.finish();
    assert_eq!(frame.len(), 236);
    assert!(frame.len() <= BLE_SDU);
    assert_eq!(relay_size(frame), 248);
}
#[test]
fn individual_sensor_frame_and_relay_outer_envelope_have_separate_budgets() {
    let messages = [
        (UnitMsg::AccelReport(report(1_000_000)), 31, 41),
        (
            UnitMsg::MarkersReport(MarkersReport {
                points: std::array::from_fn(|i| Point2::new(100 + i as u16, 200 + i as u16)),
            }),
            50,
            60,
        ),
        (
            UnitMsg::SparseMarkersReport(SparseMarkersReport {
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
            21,
            31,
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
