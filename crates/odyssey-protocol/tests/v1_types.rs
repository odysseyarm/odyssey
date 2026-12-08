use odyssey_protocol::control::BondEntry;
use odyssey_protocol::control::device::TransportMode as StoredTransportMode;
use odyssey_protocol::v1::{
    AccelConfig, BondRecord, CameraConfig, Capabilities, ConfigId, DeviceKind, Error, GyroConfig,
    OtaCode, OtaImage, PropId, StereoConfig, TransportMode,
};
use odyssey_protocol::wire::{CameraCalibrationParams, StereoCalibrationParams};
use opencv_ros_camera::{RosOpenCvIntrinsics, RosOpenCvIntrinsicsPod};

#[test]
fn code_enums_round_trip_known_codes_and_keep_unknown_ones() {
    for (code, kind) in [
        (0, DeviceKind::Tracker),
        (1, DeviceKind::Dongle),
        (2, DeviceKind::MarkerBoard),
    ] {
        assert_eq!(DeviceKind::from_code(code), kind);
        assert_eq!(kind.code(), code);
    }
    assert_eq!(DeviceKind::from_code(77), DeviceKind::Unknown(77));
    assert_eq!(DeviceKind::Unknown(77).code(), 77);
    assert_eq!(Error::from(3), Error::Failed);
    assert_eq!(u16::from(Error::Busy), 2);
    assert_eq!(PropId::from_code(5), PropId::FirmwareVersion);
    assert_eq!(ConfigId::from_code(6), ConfigId::StereoIso);
    assert_eq!(TransportMode::from_code(1), TransportMode::Ble);
    for code in 0..=10 {
        assert_eq!(OtaCode::from_code(code).code(), code);
    }
}

#[cfg(feature = "serde")]
#[test]
fn code_enums_encode_as_varints_and_decode_any_value() {
    assert_eq!(postcard::to_stdvec(&PropId::Name).expect("encodes"), [0x02]);
    assert_eq!(
        postcard::to_stdvec(&PropId::Unknown(300)).expect("encodes"),
        [0xac, 0x02]
    );
    assert_eq!(
        postcard::from_bytes::<PropId>(&[0xac, 0x02]).expect("decodes"),
        PropId::Unknown(300)
    );
    assert_eq!(
        postcard::from_bytes::<PropId>(&[0x04]).expect("decodes"),
        PropId::BootloaderVersion
    );
}

#[test]
fn capabilities_keep_their_ten_bits_and_unknown_bits() {
    let all = [
        Capabilities::BATTERY_STREAM,
        Capabilities::NETCORE_RELEASE,
        Capabilities::AUTO_TRANSPORT,
        Capabilities::BOOTLOADER_VERSION,
        Capabilities::BOND_MANAGEMENT,
        Capabilities::DERIVED_BLE_ADDRESS,
        Capabilities::MARKER_HINT,
        Capabilities::OTA,
        Capabilities::DEVICE_CONTROL,
        Capabilities::FIRMWARE_IDENTITY,
    ];
    for (bit, capability) in all.into_iter().enumerate() {
        assert_eq!(capability.0, 1 << bit);
    }
    let some = Capabilities::OTA | Capabilities::MARKER_HINT;
    assert!(some.contains(Capabilities::OTA));
    assert!(!some.contains(Capabilities::BATTERY_STREAM));
    assert!(
        Capabilities(1 << 31)
            .union(some)
            .contains(Capabilities(1 << 31))
    );
}

#[test]
fn wire_configs_convert_to_and_from_the_stored_types() {
    let accel = odyssey_protocol::AccelConfig {
        accel_odr: 150,
        b_x: 0.5,
        b_y: 1.5,
        b_z: 2.5,
        s_x: 1.1,
        s_y: 1.2,
        s_z: 1.3,
    };
    let wire = AccelConfig::from(accel);
    assert_eq!(wire.odr, 150);
    assert_eq!(wire.bias, [0.5, 1.5, 2.5]);
    assert_eq!(wire.scale, [1.1, 1.2, 1.3]);
    assert_eq!(odyssey_protocol::AccelConfig::from(wire), accel);

    let gyro = odyssey_protocol::GyroConfig {
        b_x: 1.0,
        b_y: 2.0,
        b_z: 3.0,
    };
    assert_eq!(
        odyssey_protocol::GyroConfig::from(GyroConfig::from(gyro)),
        gyro
    );

    let camera = CameraCalibrationParams {
        camera_matrix: [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
        dist_coeffs: [0.1, 0.2, 0.3, 0.4, 0.5],
    };
    assert_eq!(
        CameraCalibrationParams::from(CameraConfig::from(camera.clone())),
        camera
    );
    let stereo = StereoCalibrationParams::default();
    assert_eq!(
        StereoCalibrationParams::from(StereoConfig::from(stereo.clone())),
        stereo
    );

    let bond = BondEntry {
        bd_addr: [1, 2, 3, 4, 5, 6],
        ltk: [7; 16],
        security_level: 2,
        is_bonded: true,
        irk: Some([9; 16]),
    };
    let record = BondRecord::from(bond);
    assert_eq!(record.addr, bond.bd_addr);
    assert_eq!(record.irk, bond.irk);
    let back = BondEntry::from(record);
    assert_eq!(back.ltk, bond.ltk);
    assert!(back.is_bonded);
}

#[test]
fn transport_mode_converts_and_refuses_unknown_codes() {
    assert_eq!(
        TransportMode::from(StoredTransportMode::Ble),
        TransportMode::Ble
    );
    assert_eq!(
        StoredTransportMode::try_from(TransportMode::Usb),
        Ok(StoredTransportMode::Usb)
    );
    assert_eq!(
        StoredTransportMode::try_from(TransportMode::Unknown(9)),
        Err(Error::InvalidArgument)
    );
}

#[test]
fn ota_codes_and_images_convert_to_the_byte_codec_types() {
    use odyssey_protocol::ota::{Code, Image, Status};
    use odyssey_protocol::v1::OtaStatus;

    assert_eq!(OtaCode::from(Code::Checksum), OtaCode::Checksum);
    assert_eq!(Code::try_from(OtaCode::Checksum), Ok(Code::Checksum));
    assert_eq!(
        Code::try_from(OtaCode::Unknown(99)),
        Err(Code::InvalidFrame)
    );
    assert_eq!(Image::try_from(OtaImage::NetCore), Ok(Image::NetCore));
    assert_eq!(Image::try_from(OtaImage::Unknown(5)), Err(Code::Image));

    let status = Status {
        error: Code::Offset,
        app_slot: 2,
        supported: 3,
        staged: 1,
        receiving: Some(Image::NetCore),
        offset: 4096,
        firmware_version: [1, 2, 3],
        netcore_release: 7,
    };
    assert_eq!(Status::try_from(OtaStatus::from(status)), Ok(status));
}

const FX: f32 = 1234.5;
const SKEW: f32 = 0.25;
const CX: f32 = 639.5;
const FY: f32 = 1230.0;
const CY: f32 = 359.5;

#[test]
fn camera_config_matches_upstream_pod_construction() {
    let wire = CameraConfig {
        matrix: [FX, SKEW, CX, 0.0, FY, CY, 0.0, 0.0, 1.0],
        distortion: [0.0; 5],
    };
    let reference = RosOpenCvIntrinsics::from_params(FX, SKEW, FY, CX, CY);
    assert_eq!(
        RosOpenCvIntrinsicsPod::<f32>::from(wire),
        RosOpenCvIntrinsicsPod::from(&reference),
    );
    assert_eq!(
        CameraConfig::from(RosOpenCvIntrinsicsPod::<f32>::from(wire)),
        wire
    );
}
