//! The USB diagnostics panel: a report of the Odyssey trackers, dongles and marker boards on
//! USB, with the serial numbers, firmware versions and startup status their descriptors give.

use std::fmt::Write as _;
use std::num::NonZeroU8;
use std::time::Duration;

use gpui::component::Disableable as _;
use gpui::component::button::Button;
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestSupportExt as _, Window, div, px,
};
use nusb::descriptors::language_id::US_ENGLISH;
use odyssey_protocol::usb_diagnostics::{
    PRODUCT_SERIAL_INDEX, PRODUCT_SERIAL_PREFIX, STARTUP_INDEX, STARTUP_PREFIX, VERSION_INDEX,
};
use tokio::time::timeout;

use super::SettingsView;
use crate::components::scroll::scroll_area;
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::runtime;
use crate::theme::{Palette, palette};

const VID: u16 = 0x1915;
const USB_TIMEOUT: Duration = Duration::from_secs(2);

impl SettingsView {
    pub(super) fn usb_diagnostics_card(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let label = if self.usb_diagnostics.is_some() {
            "Hide USB diagnostics"
        } else {
            "Show USB diagnostics"
        };
        card(p)
            .gap_2()
            .child(card_title(p, "USB diagnostics"))
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Check a tracker, dongle or marker board that doesn't show up or doesn't start.",
            ))
            .child(
                div().flex().child(
                    button("usb-diagnostics", label, ButtonKind::Secondary, p)
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.usb_diagnostics.take().is_none() {
                                this.usb_diagnostics = Some(cx.new(UsbDiagnostics::new));
                            }
                            cx.notify();
                        })),
                ),
            )
            .children(self.usb_diagnostics.iter().cloned())
            .into_any_element()
    }
}

pub(super) struct UsbDiagnostics {
    report: Option<String>,
    copied: bool,
}

impl UsbDiagnostics {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            report: None,
            copied: false,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.report = None;
        self.copied = false;
        let read = runtime::spawn(read_diagnostics());
        cx.spawn(async move |this, cx| {
            let report = read.await.unwrap_or_else(|_| {
                "Couldn't finish the USB check. To try again, select Refresh report.".into()
            });
            let _ = this.update(cx, |this, cx| {
                this.report = Some(report);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for UsbDiagnostics {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let loading = self.report.is_none();
        div()
            .id("usb-diagnostics-panel")
            .test_support()
            .flex()
            .flex_col()
            .gap_4()
            .pt_2()
            .text_sm()
            .text_color(p.fg)
            .child("Connect a tracker, dongle or marker board directly to this computer using a USB cable, then select Refresh report. The report shows how each device started.")
            .child(
                scroll_area("usb-diagnostics-scroll", div(), div()
                    .id("usb-diagnostics-report")
                    .test_support()
                    .max_h(px(280.0))
                    .rounded_md()
                    .bg(p.surface_alt)
                    .p_3()
                    .children(
                        self.report
                            .as_deref()
                            .unwrap_or("Checking USB devices…")
                            .split('\n')
                            .map(|line| div().min_h(px(18.0)).child(line.to_owned())),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_3()
                    .child(
                        Button::new("usb-diagnostics-refresh")
                            .label("Refresh report")
                            .outline()
                            .disabled(loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("usb-diagnostics-copy")
                            .label(if self.copied { "Report copied" } else { "Copy report" })
                            .outline()
                            .disabled(loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(report) = &this.report {
                                    cx.write_to_clipboard(ClipboardItem::new_string(report.clone()));
                                    this.copied = true;
                                    cx.notify();
                                }
                            })),
                    ),
            )
    }
}

pub(super) async fn read_diagnostics() -> String {
    let Ok(Ok(devices)) = timeout(USB_TIMEOUT, nusb::list_devices()).await else {
        return "Couldn't check USB devices. To try again, select Refresh report. If you still can't check USB devices, contact Odyssey support.".into();
    };
    let mut report = String::new();
    for info in devices {
        let pid = info.product_id();
        let (name, serial_len) = match (info.vendor_id(), pid) {
            (VID, 0x5210) => ("ATS Lite (legacy)", 12),
            (VID, 0x5211) => ("ATS Lite1", 12),
            (VID, 0x5212) => ("Odyssey Dongle", 16),
            (VID, 0x5213) => ("Odyssey Marker Control Board", 12),
            _ => continue,
        };
        if !report.is_empty() {
            report.push_str("\n\n");
        }
        let _ = writeln!(report, "{name} (USB {VID:04x}:{pid:04x})");
        let Ok(Ok(device)) = timeout(USB_TIMEOUT, info.open()).await else {
            report.push_str("Odyssey couldn't read this device. To try again, select Refresh report. If it still doesn't work, ask Odyssey support to check USB permissions.");
            continue;
        };
        let descriptor = device.device_descriptor();
        if descriptor.vendor_id() != VID || descriptor.product_id() != pid {
            report.push_str(
                "The device changed during the check. To check again, select Refresh report.",
            );
            continue;
        }
        let serial = match descriptor.serial_number_string_index() {
            Some(index) => read_string(&device, index).await,
            None => None,
        };
        let Some(serial) = serial.filter(|serial| {
            serial.len() == serial_len
                && serial.bytes().all(|byte| byte.is_ascii_hexdigit())
                && info
                    .serial_number()
                    .is_none_or(|expected| expected.eq_ignore_ascii_case(serial))
        }) else {
            report.push_str("Couldn't check the serial number. Unplug the USB cable, then plug it back in and select Refresh report.");
            continue;
        };
        let version = read_string(
            &device,
            const { NonZeroU8::new(VERSION_INDEX).expect("version descriptor index is nonzero") },
        )
        .await;
        let startup = read_string(
            &device,
            const { NonZeroU8::new(STARTUP_INDEX).expect("startup descriptor index is nonzero") },
        )
        .await;
        if matches!(pid, 0x5211 | 0x5213) {
            let index = const {
                NonZeroU8::new(PRODUCT_SERIAL_INDEX).expect("product serial index is nonzero")
            };
            if let Some(label) = read_string(&device, index)
                .await
                .as_deref()
                .and_then(product_serial)
            {
                let _ = writeln!(report, "Product serial: {label}");
            }
        }
        let version = version
            .as_deref()
            .and_then(printable_text)
            .unwrap_or("Couldn't read version");
        let startup = startup.as_deref().map_or(
            "No startup status reported. Older firmware may skip this report.",
            startup_phase,
        );
        let _ = write!(
            report,
            "USB serial number: {serial}\nFirmware version: {version}\nStartup status: {startup}"
        );
    }
    if report.is_empty() {
        "No Odyssey USB devices found. Connect a tracker, dongle or marker board directly to this computer using a USB cable, then select Refresh report. If it's in update mode, finish the update first.".into()
    } else {
        report
    }
}

async fn read_string(device: &nusb::Device, index: NonZeroU8) -> Option<String> {
    // nusb's transfer timeout does not apply to Windows hub descriptor requests.
    timeout(
        USB_TIMEOUT,
        device.get_string_descriptor(index, US_ENGLISH, USB_TIMEOUT),
    )
    .await
    .ok()?
    .ok()
}

fn printable_text(text: &str) -> Option<&str> {
    let trimmed = text.trim_matches(' ');
    (!trimmed.is_empty() && trimmed.bytes().all(|byte| matches!(byte, b' '..=b'~')))
        .then_some(trimmed)
}

fn product_serial(descriptor: &str) -> Option<&str> {
    let label = descriptor.strip_prefix(PRODUCT_SERIAL_PREFIX)?;
    ((1..=64).contains(&label.len()) && label.bytes().all(|byte| matches!(byte, b' '..=b'~')))
        .then_some(label)
}

fn startup_phase(descriptor: &str) -> &str {
    match descriptor.strip_prefix(STARTUP_PREFIX) {
        Some(phase) => printable_text(phase).unwrap_or("Couldn't read startup status"),
        None => "Couldn't recognize startup status",
    }
}

#[cfg(test)]
mod tests {
    use super::{printable_text, product_serial, startup_phase};

    #[test]
    fn only_label_serials_can_add_a_report_line() {
        assert_eq!(product_serial("ODY-SN:M-0001"), Some("M-0001"));
        assert_eq!(product_serial("ODY-SN:m-0001"), Some("m-0001"));
        assert_eq!(product_serial("ODY-SN:a "), Some("a "));
        let longest = "S".repeat(64);
        assert_eq!(
            product_serial(&format!("ODY-SN:{longest}")),
            Some(longest.as_str())
        );
        assert_eq!(product_serial(&format!("ODY-SN: {longest}")), None);
        for invalid in ["DFU", "ODY-SN:", "ODY-SN:M\nS"] {
            assert_eq!(product_serial(invalid), None);
        }
    }

    #[test]
    fn startup_requires_known_prefix_and_printable_nonempty_payload() {
        assert_eq!(startup_phase("odyssey-startup-v1: USB ready "), "USB ready");
        assert_eq!(
            startup_phase("odyssey-startup-v1:   "),
            "Couldn't read startup status"
        );
        assert_eq!(
            startup_phase("odyssey-startup-v1:ready\nSerial: fake"),
            "Couldn't read startup status"
        );
        assert_eq!(
            startup_phase("odyssey-startup-v10:ready"),
            "Couldn't recognize startup status"
        );
        assert_eq!(printable_text("1.0\u{202e}"), None);
    }
}
