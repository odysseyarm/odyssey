//! The card that offers a device's firmware update, with its compatibility notes.

use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, TestSupportExt as _, div,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::config::FirmwareFailure;
use odyssey_hub_common::device::{Device, DeviceGate};
use odyssey_hub_server::firmware::FirmwareManifest;

use super::update_check::format_version;
use super::update_manager::FirmwareUpdateManager;
use super::update_notes::{HeldBack, NetCoreBlocked, held_back_note, net_core_blocked_note};
use super::update_task::start_firmware_update;
use crate::components::ui::{self, ButtonKind, button};
use crate::theme::Palette;

pub(super) struct Offer<'a> {
    pub current: [u32; 3],
    pub available: &'a str,
    pub device_type: &'a str,
    pub vid: u16,
    pub pid: u16,
    pub held_back: Option<&'a HeldBack>,
    pub net_core_blocked: Option<&'a NetCoreBlocked>,
    pub format_blocked: Option<&'a str>,
}

/// An installable update, its compatibility notes and the action to start it.
pub(super) fn update_available(
    device: &Device,
    manifest: Option<&FirmwareManifest>,
    manager: &FirmwareUpdateManager,
    client: Option<Client>,
    offer: &Offer<'_>,
    p: &Palette,
) -> AnyElement {
    let available = offer.available;
    let required = device.gate == DeviceGate::UpdateRequired;
    let failure = manager.records().failure(device.uuid, available);
    let title = if failure.is_some() {
        "This firmware didn't start"
    } else if required {
        "Firmware update needed"
    } else {
        "Firmware update available"
    };
    let current = device.firmware_identity.known().map_or_else(
        || format_version(offer.current),
        |version| version.to_string(),
    );
    let version = if offer.current == [0, 0, 0] && device.firmware_identity.known().is_none() {
        format!("Version {available}")
    } else {
        format!("From {current} to {available}")
    };
    let mut details = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if required { p.warning_ink } else { p.fg_strong })
                .child(title),
        )
        .child(
            div()
                .id("firmware-offer-version")
                .test_support()
                .text_xs()
                .text_color(p.fg_muted)
                .child(version),
        );
    if required {
        details = details.child(div().text_xs().text_color(p.fg).child(
            "Connect the device to this computer using the USB cable, then install the update.",
        ));
    }
    if let Some(failure) = failure {
        details = details.child(
            div()
                .id("firmware-offer-failure")
                .test_support()
                .text_xs()
                .text_color(p.warning_ink)
                .child(failure_note(failure, available)),
        );
    }
    if let Some(held_back) = offer.held_back {
        details = details.child(held_back_note(held_back, p));
    }
    if let Some(blocked) = offer.net_core_blocked {
        details = details.child(net_core_blocked_note(blocked, Some(available), p));
    }
    if let Some(blocked) = offer.format_blocked {
        details = details.child(
            div()
                .text_xs()
                .text_color(p.warning_ink)
                .child(blocked.to_owned()),
        );
    }

    let (manager, manifest, device) = (manager.clone(), manifest.cloned(), device.clone());
    let device_type = offer.device_type.to_owned();
    let (vid, pid) = (offer.vid, offer.pid);
    let row = ui::card(p)
        .id("firmware-update-offer")
        .test_support()
        .p_3()
        .flex_row()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(details);
    row.child(
        // The state is refreshed on a timer, so a second click can land before
        // this branch stops being rendered.
        button(
            format!("update-{:02x?}", device.uuid),
            if failure.is_some() {
                "Try again"
            } else {
                "Install update"
            },
            ButtonKind::Primary,
            p,
        )
        .small()
        .disabled(manager.is_updating(device.uuid))
        .on_click(move |_, _, _| {
            start_firmware_update(
                manager.clone(),
                manifest.clone(),
                device.clone(),
                device_type.clone(),
                vid,
                pid,
                client.clone(),
            );
        }),
    )
    .into_any_element()
}

/// Plain words for why a release that installed did not run.
fn failure_note(failure: FirmwareFailure, version: &str) -> String {
    match failure {
        FirmwareFailure::MotionSensor => format!(
            "Version {version} installed, but it couldn't start the motion sensor. Odyssey won't offer this version again automatically. When a newer version is available, it shows up here."
        ),
    }
}

#[cfg(all(test, feature = "ui-automation"))]
#[path = "update_available_tests.rs"]
mod tests;
