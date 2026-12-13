//! Decides what a device's firmware row offers, from the manifest and the
//! device as the hub last reported it.
//!
//! [`check_for_update_with_bootloader`] is called on every render by
//! `device_firmware_update.rs`. It returns the state to show: nothing, an
//! update (with held-back or blocked newer releases noted), or "plug in USB".
//! The click is handled by `update_task.rs`, which re-selects the entry the
//! same way so the version shown is the version installed.

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware::{self, FirmwareManifest};

use super::update_manager::semver_of;
use super::update_notes::{HeldBack, NetCoreBlocked};
use super::update_state::{FACTORY_UPDATE_BODY, FirmwareUpdateState};

/// The Odyssey Desktop version this build is, for matching against the oldest
/// desktop each firmware release declares it needs.
pub(super) fn desktop_version() -> semver::Version {
    semver::Version::parse(env!("ODYSSEY_BUILD_VERSION"))
        .expect("the build version is validated during release preparation")
}

/// "1.2.3" for a `[major, minor, patch]` version.
pub(super) fn format_version(version: [u32; 3]) -> String {
    format!("{}.{}.{}", version[0], version[1], version[2])
}

/// DFU recovery entry, not a control-capable or DFU-only running application.
pub(super) fn is_in_bootloader(device: &Device) -> bool {
    device.dfu == DfuMode::Bootloader
}

/// The ATS Lite device types, whose Bluetooth updates depend on the stage2
/// bootloader version they report.
pub(super) fn is_ats_lite(device_type: &str) -> bool {
    matches!(device_type, "atslite1" | "legacy-atslite1")
}

/// Whether the app can bring a unit running bootloader `installed` up to what `target`
/// requires over OTA: it already does, or the release carries a stage2 bootloader to stage first.
pub(super) fn ota_can_carry_bootloader(
    target: &firmware::FirmwareEntry,
    installed: &semver::Version,
) -> bool {
    target.requires_bootloader <= *installed || target.files.contains_key("stage2-bootloader")
}

/// Whether an ATS Lite has to be updated over USB because Bluetooth is not
/// allowed for it yet.
///
/// Only ATS Lite reached over BLE through the dongle (`Transport::UsbMux`) is
/// ever forced. It is forced when the unit reports no bootloader at the floor
/// (see `RADIO_OTA_MIN_BOOTLOADER` for why), or when the target needs a newer
/// bootloader than the reported one and carries none to stage first.
fn ats_ble_update_needs_usb(
    device_type: &str,
    device: &Device,
    target: &firmware::FirmwareEntry,
    radio_ota_bootloader: Option<&semver::Version>,
) -> bool {
    if !is_ats_lite(device_type) || device.transport != Transport::UsbMux {
        return false;
    }
    radio_ota_bootloader.is_none_or(|installed| !ota_can_carry_bootloader(target, installed))
}

#[cfg(test)]
pub(super) fn check_for_update(
    manifest: &FirmwareManifest,
    device: &Device,
    current_state: &FirmwareUpdateState,
) -> FirmwareUpdateState {
    check_for_update_with_bootloader(manifest, device, current_state, None)
}

/// What the manifest offers `device`, as the state its row should show.
///
/// `current_state` is only read to log a transition once instead of on every
/// render. `radio_ota_bootloader` is the bootloader the device reports, if it is
/// at the Bluetooth floor.
pub(super) fn check_for_update_with_bootloader(
    manifest: &FirmwareManifest,
    device: &Device,
    current_state: &FirmwareUpdateState,
    radio_ota_bootloader: Option<&semver::Version>,
) -> FirmwareUpdateState {
    let device_version = device.firmware_version;
    let installed = device.firmware_identity.known();
    let is_dfu_device = is_in_bootloader(device);
    // Firmware below the control floor is updated even when its version cannot be read:
    // the host cannot control it, and only a newer release restores that. A readable
    // version still has to be older than the offer, so an older bundle never downgrades it.
    let update_required = device.gate == DeviceGate::UpdateRequired;

    if device.product_id == 0
        || device_version == [0, 0, 0] && installed.is_none() && !is_dfu_device && !update_required
    {
        return FirmwareUpdateState::Idle;
    }
    let Some((vid, pid, device_type)) = firmware::device_info_from_pid(device.product_id) else {
        return FirmwareUpdateState::Idle;
    };
    if device_type == "atslite1" && is_dfu_device && radio_ota_bootloader.is_none() {
        return FirmwareUpdateState::BootloaderUnknown;
    }

    // A device in the DFU bootloader is offered the latest firmware. A connected
    // device is offered it only when it is newer, across major and minor
    // versions too (protocol upgrades). `run_firmware_update` selects from the
    // same net core reading, so the entry shown here is the one installed.
    let offer = firmware::select_firmware_with_bootloader(
        manifest,
        device_type,
        &desktop_version(),
        &semver_of(device.netcore_version).unwrap_or(semver::Version::new(0, 0, 0)),
        radio_ota_bootloader,
    );
    // A zero the hub has not settled on yet can mean the net core has
    // not answered (e.g. right after a transport swap), so it is not
    // judged as "behind".
    let readable_netcore =
        firmware::known_netcore_version(device.netcore_known, device.netcore_version);
    let is_newer = |fw: &firmware::FirmwareEntry| {
        is_dfu_device
            || installed.map_or_else(
                || {
                    update_required
                        || firmware::is_worth_installing(
                            fw,
                            device_version,
                            readable_netcore.as_ref(),
                        )
                },
                |installed| {
                    fw.version
                        .parse::<FirmwareVersion>()
                        .is_ok_and(|available| {
                            // Manifest selection enforces bootloader, netcore, and desktop floors;
                            // local Dev identity cannot suppress selected published firmware by version.
                            (installed.channel
                                == odyssey_hub_common::firmware_version::FirmwareChannel::Dev
                                && available != installed)
                                || available > installed
                                || available == installed
                                    && fw
                                        .files
                                        .get("net-core")
                                        .and_then(|file| file.version.as_ref())
                                        .zip(readable_netcore.as_ref())
                                        .is_some_and(|(carried, running)| carried > running)
                        })
                },
            )
    };
    let held_back = offer
        .held_back
        .filter(|fw| is_newer(fw))
        .map(|fw| HeldBack {
            version: fw.version.clone(),
            min_desktop: fw.min_desktop.clone(),
        });
    let net_core_blocked =
        offer
            .net_core_blocked
            .filter(|fw| is_newer(fw))
            .map(|fw| NetCoreBlocked {
                version: fw.version.clone(),
            });

    let Some(available_fw) = offer.offered.filter(|fw| is_newer(fw)) else {
        if offer.format_blocked.is_some() {
            return FirmwareUpdateState::IncompatibleBootloader;
        }
        if let Some(held_back) = held_back {
            return FirmwareUpdateState::NeedsNewerDesktop(held_back);
        }
        if let Some(blocked) = net_core_blocked {
            return FirmwareUpdateState::NetCoreBlockedNoPath(blocked);
        }
        return FirmwareUpdateState::Idle;
    };
    let available_version = available_fw.version.clone();
    let format_blocked = offer.format_blocked.map(|blocked| {
        format!(
            "Version {} needs a factory update. {FACTORY_UPDATE_BODY}",
            blocked.version
        )
    });
    let device_uuid = device.uuid;
    if ats_ble_update_needs_usb(device_type, device, available_fw, radio_ota_bootloader) {
        return FirmwareUpdateState::NeedsUsbConnection {
            current: device_version,
            available: available_version,
        };
    }

    // A unit reached only over the radio has no control connection; `update_task.rs`
    // updates it over that link.
    let radio_ota = is_ats_lite(device_type)
        && device.transport == Transport::UsbMux
        && (device.events_connected || update_required && radio_ota_bootloader.is_some());
    if device.dfu != DfuMode::None || device.control || radio_ota {
        if is_dfu_device {
            if !matches!(current_state, FirmwareUpdateState::Recover { .. }) {
                tracing::info!(
                    "DFU device {:02x?} (PID 0x{:04x}) can recover -> {}",
                    device_uuid,
                    pid,
                    available_version
                );
            }
            return FirmwareUpdateState::Recover {
                current: device_version,
                available: available_version,
                device_type: device_type.to_string(),
                vid,
                pid,
            };
        }
        if !matches!(current_state, FirmwareUpdateState::Available { .. }) {
            tracing::info!(
                "Update available for {:02x?}: {} -> {}",
                device_uuid,
                format_version(device_version),
                available_version
            );
        }
        return FirmwareUpdateState::Available {
            current: device_version,
            available: available_version,
            device_type: device_type.to_string(),
            vid,
            pid,
            held_back,
            net_core_blocked,
            format_blocked,
        };
    }

    if !matches!(
        current_state,
        FirmwareUpdateState::NeedsUsbConnection { .. }
    ) {
        tracing::info!(
            "Update available for {:02x?}: {} -> {} (needs USB connection)",
            device_uuid,
            format_version(device_version),
            available_version
        );
    }
    FirmwareUpdateState::NeedsUsbConnection {
        current: device_version,
        available: available_version,
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::EventsTransport;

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
    fn ats_ble_netcore_update_requires_reported_bounded_retry_bootloader() {
        let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
            "version": 2,
            "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [
                {
                    "version": "0.3.0",
                    "requires_bootloader": "0.2.0",
                    "requires_netcore": "0.0.0",
                    "min_desktop": "0.0.0",
                    "files": {
                        "app-a": { "sha256": "unused", "size": 8 },
                        "app-b": { "sha256": "unused", "size": 8 },
                        "net-core": { "sha256": "unused", "size": 8, "version": "0.0.2" }
                    }
                },
                {
                    "version": "0.2.0",
                    "requires_bootloader": "0.2.0",
                    "requires_netcore": "0.0.0",
                    "min_desktop": "0.0.0",
                    "files": {
                        "app-a": { "sha256": "unused", "size": 8 },
                        "app-b": { "sha256": "unused", "size": 8 }
                    }
                }
            ] } }
        }))
        .expect("valid fixture");
        let target = &manifest.devices["atslite1"].firmwares[0];
        let mut device = Device {
            uuid: [1; 6],
            transport: Transport::UsbMux,
            control: true,
            dfu: DfuMode::None,
            auto_transport: false,
            firmware_identity: "0.1.0".parse().expect("valid version"),
            firmware_version: [0, 1, 0],
            events_transport: EventsTransport::Bluetooth,
            events_connected: true,
            product_id: 0x5211,
            name: [0; 33],
            netcore_version: "0.0.1".parse().unwrap(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
            gate: DeviceGate::None,
        };

        assert!(ats_ble_update_needs_usb("atslite1", &device, target, None,));
        device.firmware_identity = FirmwareVersion::default();
        device.firmware_version = [0, 2, 0];
        let reported_bootloader = semver::Version::new(0, 2, 0);
        assert!(!ats_ble_update_needs_usb(
            "atslite1",
            &device,
            target,
            Some(&reported_bootloader),
        ));

        device.control = false;
        assert!(matches!(
            check_for_update_with_bootloader(
                &manifest,
                &device,
                &FirmwareUpdateState::Idle,
                Some(&reported_bootloader),
            ),
            FirmwareUpdateState::Available { .. }
        ));
        assert!(matches!(
            check_for_update(&manifest, &device, &FirmwareUpdateState::Idle),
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

    #[test]
    fn bluetooth_update_needs_usb_only_when_it_cannot_carry_the_bootloader() {
        let entry = |with_stage2: bool| {
            let mut files = std::collections::HashMap::new();
            if with_stage2 {
                files.insert(
                    "stage2-bootloader".to_string(),
                    firmware::FileEntry {
                        sha256: "unused".into(),
                        size: 8,
                        version: Some(semver::Version::new(0, 0, 6)),
                    },
                );
            }
            firmware::FirmwareEntry {
                version: "0.3.0".into(),
                requires_bootloader: semver::Version::new(0, 0, 6),
                requires_netcore: semver::Version::new(0, 0, 0),
                min_desktop: "0.0.0".into(),
                files,
                released: None,
            }
        };
        let mut device = device_in_dfu();
        device.dfu = DfuMode::None;
        device.transport = Transport::UsbMux;
        let old = semver::Version::new(0, 0, 5);
        let current = semver::Version::new(0, 0, 6);
        for (with_stage2, installed, forced) in [
            (true, Some(&old), false),
            (false, Some(&old), true),
            (false, Some(&current), false),
            (true, None, true),
        ] {
            assert_eq!(
                ats_ble_update_needs_usb("atslite1", &device, &entry(with_stage2), installed),
                forced,
                "stage2 in release: {with_stage2}, installed {installed:?}"
            );
        }
    }
}
