//! The firmware row of a unit that sits in its stage2 bootloader.
//!
//! The row says why the unit is in update mode, using the reason the bootloader
//! reports over USB, and offers the recovery. Recovery runs the DFU path in
//! `update_task.rs`.

use gpui::{
    AnyElement, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, div,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;
use odyssey_hub_server::firmware::FirmwareManifest;
use odyssey_protocol::bootloader_diagnostics::DfuReason;

use super::update_available::Offer;
use super::update_check::is_ats_lite;
use super::update_manager::FirmwareUpdateManager;
use super::update_task::start_firmware_update;
use crate::components::ui::{self, ButtonKind, button};
use crate::theme::Palette;

/// The name of the recovery action for a device type.
fn recover_label(device_type: &str) -> &'static str {
    if is_ats_lite(device_type) {
        "Recover tracker"
    } else {
        "Recover device"
    }
}

/// `reason` is the token the bootloader reports. A token this build does not know is shown as reported.
fn dfu_reason_text(reason: Option<&str>) -> String {
    let Some(token) = reason else {
        return "It is in update mode and isn't running its firmware.".into();
    };
    match DfuReason::parse(token) {
        Some(DfuReason::Detach) => {
            "It was restarted into update mode, and no update has finished since.".into()
        }
        Some(DfuReason::Flagged) => {
            "An earlier update left a request for update mode that was never cleared.".into()
        }
        Some(DfuReason::NoApp) => {
            "Neither copy of its firmware passed the check, so it can't start.".into()
        }
        Some(DfuReason::BootState) => "It couldn't choose which firmware to start.".into(),
        Some(DfuReason::NetcoreInvalid) => {
            "The Bluetooth firmware it received failed the check.".into()
        }
        Some(DfuReason::NetcoreFailed) => {
            "Installing the Bluetooth firmware didn't finish after several attempts.".into()
        }
        None => format!("It is in update mode. Reason reported: {token}."),
    }
}

/// A unit in update mode, why it is there, and the action that recovers it.
pub(super) fn recover_device(
    device: &Device,
    manifest: Option<&FirmwareManifest>,
    manager: &FirmwareUpdateManager,
    client: Option<Client>,
    offer: &Offer<'_>,
    p: &Palette,
) -> AnyElement {
    let label = recover_label(offer.device_type);
    let reason = manager
        .dfu_report(device, offer.vid, offer.pid)
        .and_then(|report| report.reason);
    let details = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.warning_ink)
                .child(label),
        )
        .child(
            div()
                .text_xs()
                .text_color(p.fg)
                .child(dfu_reason_text(reason.as_deref())),
        )
        .child(
            div()
                .text_xs()
                .text_color(p.fg_muted)
                .child(format!("Installs version {}.", offer.available)),
        )
        .child(
            div()
                .text_xs()
                .text_color(p.fg_muted)
                .child("Leave it plugged in with the USB cable until recovery finishes."),
        );

    let (manager, manifest, device) = (manager.clone(), manifest.cloned(), device.clone());
    let device_type = offer.device_type.to_owned();
    let (vid, pid) = (offer.vid, offer.pid);
    ui::card(p)
        .id("firmware-recover-offer")
        .p_3()
        .flex_row()
        .w_full()
        .min_w_0()
        .items_start()
        .gap_2()
        .child(details)
        .child(
            button(
                format!("recover-{:02x?}", device.uuid),
                label,
                ButtonKind::Secondary,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_its_own_plain_words_and_an_unknown_token_is_shown_as_reported() {
        let mut seen = std::collections::HashSet::new();
        for reason in DfuReason::ALL {
            let text = dfu_reason_text(Some(reason.as_str()));
            assert!(
                !text.contains(reason.as_str()),
                "{reason:?} shows its raw token: {text}"
            );
            assert!(
                seen.insert(text),
                "{reason:?} repeats another reason's words"
            );
        }
        assert!(dfu_reason_text(Some("future-reason")).contains("future-reason"));
        assert!(!seen.contains(&dfu_reason_text(None)));
    }

    #[test]
    fn only_ats_lite_units_are_called_trackers() {
        assert_eq!(recover_label("atslite1"), "Recover tracker");
        assert_eq!(recover_label("legacy-atslite1"), "Recover tracker");
        assert_eq!(recover_label("marker-control-board"), "Recover device");
    }
}
