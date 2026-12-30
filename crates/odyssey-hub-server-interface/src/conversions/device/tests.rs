#![expect(
    deprecated,
    reason = "tests check the bitfield released SDK clients read"
)]

use super::*;

/// What every tracker says to released clients: it picks between USB and Bluetooth on its own.
const PICKS_ITS_LINK: u32 = 0x10;

#[test]
fn unknown_transports_keep_the_device_and_round_trip() {
    let device = common::device::Device::try_from(Device {
        uuid: vec![1; 6],
        transport: i32::MAX,
        events_transport: i32::MAX,
        events_connected: true,
        ..Device::default()
    })
    .expect("an added transport does not invalidate the device");
    assert_eq!(device.transport, common::device::Transport::Unknown);
    assert_eq!(
        device.events_transport,
        common::device::EventsTransport::Unknown
    );
    assert!(device.events_connected);
    assert_eq!(
        common::device::Device::try_from(Device::from(device.clone())),
        Ok(device)
    );
}

#[test]
fn malformed_devices_are_still_errors() {
    for device in [
        Device::default(),
        Device {
            uuid: vec![0; 6],
            product_id: u32::MAX,
            ..Device::default()
        },
    ] {
        common::device::Device::try_from(device).expect_err("a malformed device must be rejected");
    }
}

#[test]
fn firmware_identity_crosses_the_wire_as_release_text() {
    let text = "1.2.4-nightly.20261111.t201500.gabcdef012345";
    let device = common::device::Device::try_from(Device {
        uuid: vec![0; 6],
        firmware_version_string: Some(text.to_owned()),
        ..Device::default()
    })
    .expect("a release version converts");
    assert_eq!(
        Device::from(device).firmware_version_string.as_deref(),
        Some(text)
    );
}

#[test]
fn unknown_gate_preserves_device_fields() {
    let wire = Device {
        uuid: vec![1, 2, 3, 4, 5, 6],
        name: "tracker".to_owned(),
        control: true,
        firmware_version_string: Some("1.2.3".to_owned()),
        ..Device::default()
    };
    let mut expected = common::device::Device::try_from(wire.clone()).expect("valid device");
    expected.gate = CommonDeviceGate::Unknown;
    let decoded = common::device::Device::try_from(Device {
        gate: i32::MAX,
        ..wire
    })
    .expect("unknown gate does not invalidate device");
    assert_eq!(decoded, expected);
}

#[test]
fn hub_gates_round_trip() {
    for (gate, wire_gate) in [
        (CommonDeviceGate::None, DeviceGate::None),
        (CommonDeviceGate::UpdateRequired, DeviceGate::UpdateRequired),
        (
            CommonDeviceGate::DesktopUpdateRequired,
            DeviceGate::DesktopUpdateRequired,
        ),
        (CommonDeviceGate::ConnectOverUsb, DeviceGate::ConnectOverUsb),
        (CommonDeviceGate::SchemaMismatch, DeviceGate::SchemaMismatch),
        (
            CommonDeviceGate::NoUsbPermission,
            DeviceGate::NoUsbPermission,
        ),
        (CommonDeviceGate::UsbInUse, DeviceGate::UsbInUse),
        (
            CommonDeviceGate::DongleUpdateRequired,
            DeviceGate::DongleUpdateRequired,
        ),
    ] {
        let wire = Device {
            uuid: vec![0; 6],
            gate: wire_gate as i32,
            capabilities: PICKS_ITS_LINK,
            ..Device::default()
        };
        let decoded = common::device::Device::try_from(wire.clone()).expect("valid device");
        assert_eq!(decoded.gate, gate, "{wire_gate:?}");
        assert_eq!(Device::from(decoded), wire, "{gate:?}");
    }
}

#[test]
fn dfu_modes_round_trip_and_unknown_does_not_offer_flashing() {
    for (wire_mode, mode) in [
        (DfuMode::None as i32, CommonDfuMode::None),
        (DfuMode::Bootloader as i32, CommonDfuMode::Bootloader),
        (DfuMode::Application as i32, CommonDfuMode::Application),
        (i32::MAX, CommonDfuMode::None),
    ] {
        let device = common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            dfu: wire_mode,
            ..Device::default()
        })
        .expect("valid device");
        assert_eq!(device.dfu, mode, "{wire_mode}");
        assert_eq!(
            Device::from(device).dfu,
            DfuMode::try_from(wire_mode).unwrap_or_default() as i32,
            "{wire_mode}"
        );
    }
}

#[test]
fn netcore_version_round_trips_with_the_legacy_counter_beside_it() {
    for (known, version, release) in [
        (false, None, 0),
        (true, None, 0),
        (true, Some("0.0.3"), 3),
        (true, Some("0.1.0"), 0),
        (true, Some("0.1.1-dev+gabcdef012345.dirty"), 0),
        (
            true,
            Some("0.0.7-nightly.20261111.t201500.gabcdef012345"),
            0,
        ),
    ] {
        let wire = Device {
            uuid: vec![0; 6],
            netcore_known: known,
            netcore_version: version.map(str::to_owned),
            netcore_release: release,
            capabilities: PICKS_ITS_LINK | if known { 0x08 } else { 0 },
            ..Device::default()
        };
        let decoded = common::device::Device::try_from(wire.clone()).expect("valid version");
        assert_eq!(decoded.netcore_known, known, "{version:?}");
        assert_eq!(Device::from(decoded), wire, "{version:?}");
    }
}

#[test]
fn a_hub_that_only_sends_the_counter_reports_net_core_zero_zero_n() {
    let decode = |release| {
        common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            netcore_known: true,
            netcore_release: release,
            ..Device::default()
        })
    };
    assert_eq!(
        decode(3).expect("valid counter").netcore_version,
        "0.0.3".parse().unwrap()
    );
    assert_eq!(
        decode(0).expect("valid counter").netcore_version,
        common::firmware_version::FirmwareVersion::default()
    );
    assert_eq!(
        decode(u32::from(u16::MAX) + 1),
        Err("net core release exceeds u16")
    );
}

#[test]
fn unreadable_versions_are_unknown_and_keep_the_device() {
    let unknown = common::firmware_version::FirmwareVersion::default();
    let device = common::device::Device::try_from(Device {
        uuid: vec![0; 6],
        firmware_version_string: Some("1.2.3-rc.1".to_owned()),
        netcore_version: Some("0.1".to_owned()),
        bootloader_version: Some("one".to_owned()),
        control: true,
        ..Device::default()
    })
    .expect("version text does not invalidate the device");
    assert_eq!(device.firmware_identity, unknown);
    assert_eq!(device.netcore_version, unknown);
    assert_eq!(device.bootloader_version, unknown);
    assert!(device.control);
}

#[test]
fn bootloader_version_round_trips_as_text() {
    let wire = Device {
        uuid: vec![0; 6],
        bootloader_version: Some("0.2.1-dev+gabcdef012345".into()),
        capabilities: PICKS_ITS_LINK,
        ..Device::default()
    };
    let decoded = common::device::Device::try_from(wire.clone()).expect("valid version");
    assert_eq!(decoded.bootloader_version.core, [0, 2, 1]);
    assert_eq!(Device::from(decoded), wire);
}

#[test]
fn an_unknown_availability_does_not_hide_other_features() {
    let wire = Device {
        uuid: vec![0; 6],
        tracking: Availability::Available as i32,
        battery: Availability::Unavailable as i32,
        rename: 99,
        ..Device::default()
    };
    let device = common::device::Device::try_from(wire).unwrap();
    assert_eq!(device.availability.rename, CommonAvailability::Unknown);
    assert_eq!(device.availability.alignment, CommonAvailability::Unknown);
    let decoded = Device::from(device);
    assert_eq!(decoded.tracking(), Availability::Available);
    assert_eq!(decoded.battery(), Availability::Unavailable);
}

#[test]
fn released_clients_read_the_capability_bits() {
    let device = common::device::Device {
        control: true,
        events_connected: true,
        dfu: CommonDfuMode::Application,
        netcore_known: true,
        ..common::device::Device::try_from(Device {
            uuid: vec![0; 6],
            ..Device::default()
        })
        .expect("valid device")
    };
    assert_eq!(Device::from(device).capabilities, 0x1F);
}
