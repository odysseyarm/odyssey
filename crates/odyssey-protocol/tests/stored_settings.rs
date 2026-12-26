//! Settings saved while they still held the IMU report rate must keep decoding without it.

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
