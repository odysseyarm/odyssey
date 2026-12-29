use odyssey_hub_common::device::{DeviceAvailability, EventsTransport};

use super::*;

#[test]
fn dfu_only_runtime_is_updatable_but_unknown_version_never_counts_as_recovery() {
    let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "marker-control-board": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": "0.1.1", "requires_bootloader": "0.0.1", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.3",
            "files": { "app": { "sha256": "unused", "size": 1 } }
        }] } }
    }))
    .unwrap();
    let mut device = Device {
        uuid: [1; 6],
        transport: Transport::Usb,
        control: false,
        dfu: DfuMode::Application,
        auto_transport: false,
        availability: DeviceAvailability::default(),
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0, 1, 0],
        events_transport: EventsTransport::Wired,
        events_connected: false,
        product_id: 0x5213,
        name: [0; 33],
        netcore_version: FirmwareVersion::default(),
        netcore_known: false,
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
    };
    assert!(!is_in_bootloader(&device));
    assert!(matches!(
        check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
        FirmwareUpdateState::Available { .. }
    ));
    device.firmware_version = [0, 0, 0];
    assert!(!is_in_bootloader(&device));
    assert!(matches!(
        check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
        FirmwareUpdateState::Idle
    ));
    device.gate = DeviceGate::UpdateRequired;
    assert!(matches!(
        check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
        FirmwareUpdateState::Available { .. }
    ));
    device.gate = DeviceGate::None;
    device.dfu = DfuMode::Bootloader;
    assert!(is_in_bootloader(&device));
    assert!(matches!(
        check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
        FirmwareUpdateState::Recover { .. }
    ));
}

#[test]
fn full_versions_order_nightlies_and_stable_releases() {
    let make_manifest = |versions: &[&str]| {
        serde_json::from_value(serde_json::json!({
            "version": 2,
            "devices": { "marker-control-board": { "oldest_updatable_bootloader": "0.0.0", "firmwares": versions.iter().map(|version| {
                serde_json::json!({
                    "version": version,
                    "requires_bootloader": "0.0.1",
                    "requires_netcore": "0.0.0",
                    "min_desktop": "0.7.3",
                    "files": { "app": { "sha256": "unused", "size": 1 } }
                })
            }).collect::<Vec<_>>() } }
        }))
        .unwrap()
    };
    let older = "0.1.1-nightly.20261111.t010000.g000000000001";
    let newer = "0.1.1-nightly.20261111.t020000.g000000000002";
    let identity = |text: &str| {
        text.parse::<FirmwareVersion>()
            .expect("fixture is a firmware version")
    };
    let mut device = Device {
        uuid: [1; 6],
        transport: Transport::Usb,
        control: true,
        dfu: DfuMode::None,
        auto_transport: false,
        availability: DeviceAvailability::default(),
        firmware_identity: identity(older),
        firmware_version: [0, 1, 1],
        events_transport: EventsTransport::Wired,
        events_connected: false,
        product_id: 0x5213,
        name: [0; 33],
        netcore_version: FirmwareVersion::default(),
        netcore_known: false,
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
    };
    let state = check_for_update(
        &make_manifest(&[newer, older]),
        &device,
        &FirmwareUpdateState::Idle,
    );
    assert!(
        matches!(state, FirmwareUpdateState::Available { available, .. } if available == newer)
    );

    device.firmware_identity = identity(newer);
    let state = check_for_update(
        &make_manifest(&["0.1.1", newer, older]),
        &device,
        &FirmwareUpdateState::Idle,
    );
    assert!(
        matches!(state, FirmwareUpdateState::Available { available, .. } if available == "0.1.1")
    );

    device.firmware_identity = identity("9.9.9-dev+gabcdef012345.dirty");
    let state = check_for_update(
        &make_manifest(&["0.1.1"]),
        &device,
        &FirmwareUpdateState::Idle,
    );
    assert!(
        matches!(state, FirmwareUpdateState::Available { available, .. } if available == "0.1.1")
    );
    device.firmware_identity = identity("0.1.25-dev+g1210b30776cb.dirty");
    assert!(matches!(
        check_for_update(
            &make_manifest(&["0.1.25-dev+g1210b30776cb.dirty"]),
            &device,
            &FirmwareUpdateState::Idle,
        ),
        FirmwareUpdateState::Idle
    ));
}

#[test]
fn matching_application_only_offers_a_real_net_core_upgrade() {
    let app = "0.1.25-dev+g43f1e17fadcb.dirty";
    let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.6", "firmwares": [{
            "version": app, "requires_bootloader": "0.0.7", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.3",
            "files": { "net-core": {
                "version": "0.1.1-dev+g43f1e17fadcb.dirty", "sha256": "unused", "size": 1
            } }
        }] } }
    }))
    .expect("valid manifest");
    let mut device = Device {
        uuid: [1; 6],
        transport: Transport::Usb,
        control: true,
        dfu: DfuMode::Application,
        auto_transport: true,
        availability: DeviceAvailability::default(),
        firmware_identity: app.parse().expect("valid application version"),
        firmware_version: [0, 1, 25],
        events_transport: EventsTransport::Wired,
        events_connected: true,
        product_id: 0x5211,
        name: [0; 33],
        netcore_version: FirmwareVersion::default(),
        netcore_known: true,
        bootloader_version: "0.0.7".parse().expect("valid update mode version"),
        gate: DeviceGate::None,
    };
    let bootloader = semver_of(device.bootloader_version);
    for (running, should_offer) in [
        ("0.1.0", true),
        ("0.1.1-dev+g43f1e17fadcb", false),
        ("0.1.1-dev+g43f1e17fadcb.dirty", false),
        ("0.1.1", false),
    ] {
        device.netcore_version = running.parse().expect("valid Bluetooth firmware version");
        let offer = check_for_update_with_bootloader(
            &manifest,
            &device,
            &FirmwareUpdateState::Idle,
            bootloader.as_ref(),
        );
        assert_eq!(
            matches!(offer, FirmwareUpdateState::Available { .. }),
            should_offer,
            "{running}: {offer:?}"
        );
    }
}

#[test]
fn an_older_bundle_never_replaces_newer_firmware_even_when_update_is_required() {
    let older = "0.1.1-nightly.20261111.t010000.g000000000001";
    let newer = "0.1.1-nightly.20261111.t020000.g000000000002";
    let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "marker-control-board": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
            "version": older, "requires_bootloader": "0.0.1", "requires_netcore": "0.0.0",
            "min_desktop": "0.7.3",
            "files": { "app": { "sha256": "unused", "size": 1 } }
        }] } }
    }))
    .unwrap();
    let device = Device {
        uuid: [1; 6],
        transport: Transport::Usb,
        control: false,
        dfu: DfuMode::Application,
        auto_transport: false,
        availability: DeviceAvailability::default(),
        firmware_identity: newer.parse().unwrap(),
        firmware_version: [0, 1, 1],
        events_transport: EventsTransport::Wired,
        events_connected: false,
        product_id: 0x5213,
        name: [0; 33],
        netcore_version: FirmwareVersion::default(),
        netcore_known: false,
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::UpdateRequired,
    };
    assert!(matches!(
        check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
        FirmwareUpdateState::Idle
    ));
}
#[test]
fn a_tracker_behind_a_dongle_needs_usb_for_any_update() {
    let manifest = atslite_manifest("0.0.0");
    let mut device = device_in_dfu();
    device.dfu = DfuMode::None;
    device.control = true;
    device.transport = Transport::UsbMux;
    device.firmware_identity = "0.1.0".parse().expect("valid version");
    device.firmware_version = [0, 1, 0];
    let reported = semver::Version::new(0, 0, 6);
    assert!(matches!(
        check_for_update_with_bootloader(
            &manifest,
            &device,
            &FirmwareUpdateState::Idle,
            Some(&reported),
        ),
        FirmwareUpdateState::NeedsUsbConnection { .. }
    ));
}

fn device_in_dfu() -> Device {
    Device {
        uuid: [1; 6],
        transport: Transport::Usb,
        control: false,
        dfu: DfuMode::Bootloader,
        auto_transport: false,
        availability: DeviceAvailability::default(),
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0, 0, 0],
        events_transport: EventsTransport::Wired,
        events_connected: false,
        product_id: 0x5211,
        name: [0; 33],
        netcore_version: FirmwareVersion::default(),
        netcore_known: false,
        bootloader_version: FirmwareVersion::default(),
        gate: DeviceGate::None,
    }
}

fn atslite_manifest(oldest_updatable_bootloader: &str) -> FirmwareManifest {
    serde_json::from_value(serde_json::json!({
        "version": 2,
        "devices": { "atslite1": { "oldest_updatable_bootloader": oldest_updatable_bootloader, "firmwares": [{
            "version": "0.3.0",
            "requires_bootloader": "0.0.6",
            "requires_netcore": "0.0.0",
            "min_desktop": "0.0.0",
            "files": {
                "app-a": { "sha256": "unused", "size": 8 },
                "app-b": { "sha256": "unused", "size": 8 }
            }
        }] } }
    }))
    .expect("valid fixture")
}

#[test]
fn unit_in_stage2_dfu_is_offered_recovery_not_an_update() {
    let device = device_in_dfu();
    let manifest = atslite_manifest("0.0.0");
    let reported = semver::Version::new(0, 0, 6);
    assert!(matches!(
        check_for_update_with_bootloader(
            &manifest,
            &device,
            &FirmwareUpdateState::Idle,
            Some(&reported),
        ),
        FirmwareUpdateState::Recover { .. }
    ));
    assert!(matches!(
        check_for_update_with_bootloader(&manifest, &device, &FirmwareUpdateState::Idle, None),
        FirmwareUpdateState::BootloaderUnknown
    ));
}

#[test]
fn unit_in_stage2_dfu_below_the_oldest_updatable_bootloader_needs_a_factory_update() {
    let device = device_in_dfu();
    let manifest = atslite_manifest("0.0.6");
    let reported = semver::Version::new(0, 0, 5);
    assert!(matches!(
        check_for_update_with_bootloader(
            &manifest,
            &device,
            &FirmwareUpdateState::Idle,
            Some(&reported),
        ),
        FirmwareUpdateState::IncompatibleBootloader
    ));
}
