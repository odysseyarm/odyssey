//! Settings that other firmware versions saved must keep decoding.

#![cfg(feature = "minicbor")]

use minicbor::{Decode, Encode};
use odyssey_protocol::AccelConfig;

/// `AccelConfig` as firmware saved it while it held the report rate.
#[derive(Encode)]
struct SavedAccelConfig {
    #[n(0)]
    accel_odr: u16,
    #[n(1)]
    b_x: f32,
    #[n(2)]
    b_y: f32,
    #[n(3)]
    b_z: f32,
    #[n(4)]
    s_x: f32,
    #[n(5)]
    s_y: f32,
    #[n(6)]
    s_z: f32,
}

/// The report rate as nightly firmware saved it, after every other setting.
#[derive(Encode)]
struct SavedImuConfig {
    #[n(0)]
    report_hz: u16,
}

#[derive(Encode)]
struct SavedSettings {
    #[n(0)]
    accel_config: SavedAccelConfig,
    #[n(1)]
    imu_config: SavedImuConfig,
}

/// Mirrors how the firmware `GeneralSettings` carries the calibration.
#[derive(Decode)]
struct Settings {
    #[n(0)]
    accel_config: AccelConfig,
}

#[test]
fn settings_saved_with_a_report_rate_decode_without_it() {
    let saved = SavedSettings {
        accel_config: SavedAccelConfig {
            accel_odr: 400,
            b_x: 0.5,
            b_y: 1.5,
            b_z: 2.5,
            s_x: 1.1,
            s_y: 1.2,
            s_z: 1.3,
        },
        imu_config: SavedImuConfig { report_hz: 400 },
    };
    // Whatever the flash holds next must stay untouched.
    let bytes = minicbor::to_vec((saved, 7_u8)).expect("encodes");
    let (settings, next): (Settings, u8) = minicbor::decode(&bytes).expect("old bytes decode");
    let expected = AccelConfig {
        b_x: 0.5,
        b_y: 1.5,
        b_z: 2.5,
        s_x: 1.1,
        s_y: 1.2,
        s_z: 1.3,
    };
    assert_eq!(settings.accel_config, expected);
    assert_eq!(next, 7);
    let bytes = minicbor::to_vec(expected).expect("encodes");
    let decoded: AccelConfig = minicbor::decode(&bytes).expect("current bytes decode");
    assert_eq!(decoded, expected);
}

/// Mirrors the end of the firmware `GeneralSettings` before a choice of shot detection.
#[derive(Debug, Encode, Decode, PartialEq)]
struct WithoutShotDetection {
    #[n(8)]
    name: String,
}

/// Mirrors the end of it now. Index 9 held the report rate.
#[derive(Debug, Encode, Decode, PartialEq)]
struct WithShotDetection {
    #[n(8)]
    name: String,
    #[n(10)]
    shot_detection: Option<u16>,
}

#[test]
fn settings_saved_without_shot_detection_decode_with_it_unset() {
    let name = || "Left gun".to_owned();
    let earlier = minicbor::to_vec(WithoutShotDetection { name: name() }).expect("encodes");
    for shot_detection in [None, Some(0), Some(1), Some(300)] {
        let current = WithShotDetection {
            name: name(),
            shot_detection,
        };
        let bytes = minicbor::to_vec(&current).expect("encodes");
        assert_eq!(bytes == earlier, shot_detection.is_none());
        let decoded: WithShotDetection = minicbor::decode(&bytes).expect("current bytes decode");
        assert_eq!(decoded, current);
        // A tracker can go back to the earlier firmware.
        let decoded: WithoutShotDetection =
            minicbor::decode(&bytes).expect("earlier firmware decodes");
        assert_eq!(decoded.name, current.name);
    }
}
