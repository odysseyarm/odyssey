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
pub(crate) fn desktop_version() -> semver::Version {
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

/// Whether an ATS Lite has to be plugged in for an update. Trackers update only over USB,
/// so one reached through a dongle (`Transport::UsbMux`) always does.
fn ats_ble_update_needs_usb(device_type: &str, device: &Device) -> bool {
    is_ats_lite(device_type) && device.transport == Transport::UsbMux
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
                            // Manifest selection already enforces the bootloader, net core and
                            // Desktop floors. A local Dev build is offered any published release
                            // that differs from it, whatever the version order.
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
                                        .is_some_and(|(carried, running)| {
                                            carried.cmp_precedence(running).is_gt()
                                        })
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
    if ats_ble_update_needs_usb(device_type, device) {
        return FirmwareUpdateState::NeedsUsbConnection {
            current: device_version,
            available: available_version,
        };
    }

    if device.dfu != DfuMode::None || device.control {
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
mod tests;
