//! The firmware row of one device: status text, progress, and the entry point
//! to start an update.
//!
//! Availability comes from `update_check.rs`, fed with the bootloader the device
//! reports, read through `update_manager.rs`. Starting an update is
//! `update_available.rs`, which hands off to `update_task.rs`.

use gpui::{
    AnyElement, InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _,
    TestSupportExt as _, div,
};
use odyssey_hub_common::device::{Device, DeviceGate};
use odyssey_hub_server::HubService;
use odyssey_hub_server::firmware::FirmwareManifest;

use super::recover_device::recover_device;
use super::update_available::{Offer, update_available};
use super::update_check::{check_for_update_with_bootloader, format_version};
use super::update_manager::FirmwareUpdateManager;
use super::update_notes::{held_back_note, net_core_blocked_note};
use super::update_state::{
    BYTES_PER_KB, FACTORY_UPDATE_BODY, FirmwareUpdateState, percent_complete,
};
use crate::components::ui;
use crate::theme::Palette;

/// The device's update state, with availability checked again.
fn checked_state(
    device: &Device,
    manifest: Option<&FirmwareManifest>,
    manager: &FirmwareUpdateManager,
) -> FirmwareUpdateState {
    let device_uuid = device.uuid;
    let current_state = manager.get_state(device_uuid);
    if current_state.is_before_update() {
        let next_state = match manifest {
            Some(manifest) => {
                let actual = odyssey_hub_server::firmware::device_info_from_pid(device.product_id)
                    .and_then(|(vid, pid, _)| manager.actual_bootloader_version(device, vid, pid));
                check_for_update_with_bootloader(manifest, device, &current_state, actual.as_ref())
            }
            None => FirmwareUpdateState::Idle,
        };
        manager.set_before_update_state(device_uuid, next_state);
    }
    manager.get_state(device_uuid)
}

/// A device's update in a few words, for a list with one line per device.
#[derive(Clone, Copy)]
pub(crate) enum UpdateNote {
    /// The last update failed, so someone has to look at it.
    Failed(&'static str),
    Info(&'static str),
}

pub(crate) fn update_note(
    device: &Device,
    manifest: Option<&FirmwareManifest>,
    manager: &FirmwareUpdateManager,
) -> Option<UpdateNote> {
    if device.gate == DeviceGate::Unknown {
        return None;
    }
    Some(match checked_state(device, manifest, manager) {
        FirmwareUpdateState::Failed(_) => UpdateNote::Failed("Update failed"),
        FirmwareUpdateState::Complete => UpdateNote::Info("Updated"),
        FirmwareUpdateState::Available { .. } | FirmwareUpdateState::NeedsUsbConnection { .. } => {
            UpdateNote::Info("Update available")
        }
        state if !state.is_before_update() => UpdateNote::Info("Updating…"),
        _ => return None,
    })
}

/// Firmware update status for one device, with the button that starts the update.
///
/// Availability is computed on every render rather than cached: the manifest
/// and the device can change between renders, and a running update owns the
/// state, which `set_before_update_state` never overwrites.
pub(crate) fn device_firmware_update(
    device: &Device,
    manifest: Option<&FirmwareManifest>,
    manager: &FirmwareUpdateManager,
    service: Option<HubService>,
    p: &Palette,
) -> AnyElement {
    if device.gate == DeviceGate::Unknown {
        return div().into_any_element();
    }

    let device_uuid = device.uuid;
    let state = checked_state(device, manifest, manager);
    let update_required = device.gate == DeviceGate::UpdateRequired;
    match &state {
        FirmwareUpdateState::Idle if update_required => div()
            .text_xs()
            .text_color(p.warning_ink)
            .child("This device needs a firmware update before you can use it, but no compatible update is available. Contact Odyssey support.")
            .into_any_element(),
        FirmwareUpdateState::Idle => div().into_any_element(),
        FirmwareUpdateState::NeedsUsbConnection { current, available } => div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_1()
            .text_xs()
            .child(
                div()
                    .id("usb-update-version")
                    .test_support()
                    .text_color(p.warning_ink)
                    .child(format!("Update from {} to {available}", format_version(*current))),
            )
            .child(
                div()
                    .id("usb-update-instructions")
                    .test_support()
                    .italic()
                    .text_color(p.fg_muted)
                    .child(state.status_text()),
            )
            .into_any_element(),
        FirmwareUpdateState::NeedsNewerDesktop(held_back) => held_back_note(held_back, p),
        FirmwareUpdateState::BootloaderUnknown => div()
            .text_xs()
            .text_color(p.warning_ink)
            .child(if manager.dfu_report_fails(device_uuid) {
                "Couldn't read what's installed on this tracker. Make sure the USB cable is pushed in firmly. Odyssey keeps trying."
            } else {
                state.status_text()
            })
            .into_any_element(),
        FirmwareUpdateState::IncompatibleBootloader => div()
            .flex()
            .flex_col()
            .gap_1()
            .text_xs()
            .text_color(p.warning_ink)
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(state.status_text()),
            )
            .child(FACTORY_UPDATE_BODY)
            .into_any_element(),
        FirmwareUpdateState::NetCoreBlockedNoPath(blocked) => {
            net_core_blocked_note(blocked, None, p)
        }
        FirmwareUpdateState::Recover {
            current,
            available,
            device_type,
            vid,
            pid,
        } => recover_device(
            device,
            manifest,
            manager,
            service,
            &Offer {
                current: *current,
                available,
                device_type,
                vid: *vid,
                pid: *pid,
                held_back: None,
                net_core_blocked: None,
                format_blocked: None,
            },
            p,
        ),
        FirmwareUpdateState::Available {
            current,
            available,
            device_type,
            vid,
            pid,
            held_back,
            net_core_blocked,
            format_blocked,
        } => update_available(
            device,
            manifest,
            manager,
            service,
            &Offer {
                current: *current,
                available,
                device_type,
                vid: *vid,
                pid: *pid,
                held_back: held_back.as_ref(),
                net_core_blocked: net_core_blocked.as_ref(),
                format_blocked: format_blocked.as_deref(),
            },
            p,
        ),
        FirmwareUpdateState::Flashing { progress, total }
        | FirmwareUpdateState::FlashingNetCore { progress, total } => {
            flash_progress(state.status_text(), *progress, *total, p)
        }
        FirmwareUpdateState::Downloading
        | FirmwareUpdateState::Detaching
        | FirmwareUpdateState::WaitingForDfu
        | FirmwareUpdateState::WaitingForDongleButton
        | FirmwareUpdateState::InstallingDongleBootloader
        | FirmwareUpdateState::DongleSetupRequired
        | FirmwareUpdateState::VerifyingNetCore
        | FirmwareUpdateState::InstallingNetCore
        | FirmwareUpdateState::FinishingNetCore
        | FirmwareUpdateState::Rebooting
        | FirmwareUpdateState::Verifying => div()
            .text_xs()
            .text_color(p.accent_ink)
            .child(state.status_text())
            .into_any_element(),
        FirmwareUpdateState::Complete => {
            let manager = manager.clone();
            div()
                .text_xs()
                .text_color(p.success_ink)
                .child(state.status_text())
                .child(
                    ui::button(
                        gpui::SharedString::from(format!(
                            "ack-firmware-{}",
                            hex::encode(device_uuid)
                        )),
                        "Done",
                        ui::ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(move |_, _, _| manager.dismiss_result(device_uuid)),
                )
                .into_any_element()
        }
        FirmwareUpdateState::Failed(error) => {
            let manager = manager.clone();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .text_xs()
                .text_color(p.danger_ink)
                .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(state.status_text()))
                .child(error.clone())
                .child("If the device is in update mode, connect it to this computer using the USB cable. Then select Check for updates.")
                .child(ui::button(
                    gpui::SharedString::from(format!("retry-firmware-{}", hex::encode(device_uuid))),
                    "Check for updates",
                    ui::ButtonKind::Secondary,
                    p,
                ).small().on_click(move |_, _, _| manager.retry_failed(device_uuid)))
                .into_any_element()
        }
    }
}

/// A label, a progress bar and the byte counts of an image being written.
pub(super) fn flash_progress(
    label: &str,
    progress: usize,
    total: usize,
    p: &Palette,
) -> AnyElement {
    let percent = percent_complete(progress, total);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(gpui::px(128.0))
        .child(
            div()
                .text_xs()
                .text_color(p.accent_ink)
                .child(format!("{label} {percent}%. Leave it plugged in.")),
        )
        .child(ui::progress_bar(p, percent))
        .child(div().text_xs().text_color(p.fg_muted).child(format!(
            "{} of {} kilobytes",
            progress / BYTES_PER_KB,
            total / BYTES_PER_KB
        )))
        .into_any_element()
}
