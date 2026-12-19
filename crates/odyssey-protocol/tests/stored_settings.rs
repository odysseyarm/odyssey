//! Settings saved before `ImuConfig` existed must keep decoding, with the default report rate.

#![cfg(feature = "minicbor")]

use minicbor::{Decode, Encode};
use odyssey_protocol::{AccelConfig, ImuConfig};

/// `AccelConfig` as firmware saved it before the report rate moved to `ImuConfig`.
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

/// The settings as saved before the `imu_config` field existed.
#[derive(Encode)]
struct SavedSettings {
    #[n(0)]
    accel_config: SavedAccelConfig,
}

/// Mirrors how the firmware `GeneralSettings` carries the two configs.
#[derive(Encode, Decode)]
struct Settings {
    #[n(0)]
    accel_config: AccelConfig,
    #[n(1)]
    #[cbor(default)]
    imu_config: ImuConfig,
}

#[test]
fn old_format_settings_decode_with_the_default_report_rate() {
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
    };
    let bytes = minicbor::to_vec(saved).expect("encodes");
    let settings: Settings = minicbor::decode(&bytes).expect("old bytes decode");
    assert_eq!(settings.imu_config, ImuConfig::default());
    assert_eq!(settings.accel_config.b_x, 0.5);
    assert_eq!(settings.accel_config.b_z, 2.5);
    assert_eq!(settings.accel_config.s_x, 1.1);
    assert_eq!(settings.accel_config.s_z, 1.3);
}

#[test]
fn settings_in_the_current_format_round_trip() {
    let settings = Settings {
        accel_config: AccelConfig {
            b_x: 0.5,
            s_z: 1.3,
            ..AccelConfig::default()
        },
        imu_config: ImuConfig { report_hz: 400 },
    };
    let bytes = minicbor::to_vec(&settings).expect("encodes");
    let decoded: Settings = minicbor::decode(&bytes).expect("current bytes decode");
    assert_eq!(decoded.imu_config, settings.imu_config);
    assert_eq!(decoded.accel_config, settings.accel_config);
}
