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
use odyssey_protocol::ProductId;
use odyssey_protocol::usb_diagnostics::{
    CRASH_INDEX, CRASH_PREFIX, PRODUCT_SERIAL_INDEX, PRODUCT_SERIAL_PREFIX, STARTUP_INDEX,
    STARTUP_PREFIX, VERSION_INDEX,
};
use odyssey_usb::Refusal;
use odyssey_usb::find::{self, Kind, uuid_from_serial};
use tokio::time::timeout;

use super::SettingsView;
use crate::components::scroll::scroll_area;
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::runtime;
use crate::theme::{Palette, palette};
use crate::views::device_label::{NO_USB_PERMISSION, USB_IN_USE};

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
    let Ok(Ok(devices)) = timeout(USB_TIMEOUT, find::list()).await else {
        return "Couldn't check USB devices. To try again, select Refresh report. If you still can't check USB devices, contact Odyssey support.".into();
    };
    let mut report = String::new();
    for found in devices {
        if found.kind() == Kind::Bootloader {
            continue;
        }
        let name = match found.product() {
            ProductId::AtsVm => "ATS VM",
            ProductId::AtsLite => "ATS Lite (legacy)",
            ProductId::AtsPro => "ATS Lite1",
            ProductId::Mux => "Odyssey Dongle",
            ProductId::MarkerBoard => "Odyssey Marker Control Board",
        };
        let info = found.info();
        let (vid, pid) = (info.vendor_id(), info.product_id());
        if !report.is_empty() {
            report.push_str("\n\n");
        }
        let _ = writeln!(report, "{name} (USB {vid:04x}:{pid:04x})");
        let device = match timeout(USB_TIMEOUT, info.open()).await {
            Ok(Ok(device)) => device,
            failed => {
                let refusal = failed
                    .ok()
                    .and_then(Result::err)
                    .as_ref()
                    .and_then(Refusal::of);
                report.push_str(match refusal {
                    Some(Refusal::NoPermission) => NO_USB_PERMISSION,
                    Some(Refusal::InUse) => USB_IN_USE,
                    None => "Odyssey couldn't read this device. To try again, select Refresh report. If it still doesn't work, contact Odyssey support.",
                });
                continue;
            }
        };
        let descriptor = device.device_descriptor();
        if descriptor.vendor_id() != vid || descriptor.product_id() != pid {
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
            uuid_from_serial(found.product(), serial).is_some()
                && info
                    .serial_number()
                    .is_none_or(|expected| expected.eq_ignore_ascii_case(serial))
        }) else {
            report.push_str("Couldn't check the serial number. Unplug the USB cable, then plug it back in and select Refresh report.");
            continue;
        };
        let descriptors = Descriptors {
            product_serial: match found.product() {
                ProductId::AtsPro | ProductId::MarkerBoard => {
                    read_diagnostic(&device, PRODUCT_SERIAL_INDEX).await
                }
                _ => None,
            },
            version: read_diagnostic(&device, VERSION_INDEX).await,
            startup: read_diagnostic(&device, STARTUP_INDEX).await,
            crash: match found.product() {
                ProductId::AtsLite | ProductId::AtsPro => {
                    read_diagnostic(&device, CRASH_INDEX).await
                }
                _ => None,
            },
        };
        report.push_str(&descriptors.report(&serial));
    }
    if report.is_empty() {
        "No Odyssey USB devices found. Connect a tracker, dongle or marker board directly to this computer using a USB cable, then select Refresh report. If it's in update mode, finish the update first.".into()
    } else {
        report
    }
}

/// The diagnostics of one device. `None` for a descriptor that it doesn't have or didn't answer for.
#[derive(Default)]
struct Descriptors {
    product_serial: Option<String>,
    version: Option<String>,
    startup: Option<String>,
    crash: Option<String>,
}

impl Descriptors {
    /// The lines about the device with this USB serial number. Older firmware lacks some of the
    /// descriptors, so each optional one adds a line or is left out.
    fn report(&self, serial: &str) -> String {
        let mut report = String::new();
        if let Some(label) = self.product_serial.as_deref().and_then(product_serial) {
            let _ = writeln!(report, "Product serial: {label}");
        }
        let version = self
            .version
            .as_deref()
            .and_then(printable_text)
            .unwrap_or("Couldn't read version");
        let startup = self.startup.as_deref().map_or(
            "No startup status reported. Older firmware may skip this report.",
            startup_phase,
        );
        let _ = write!(
            report,
            "USB serial number: {serial}\nFirmware version: {version}\nStartup status: {startup}"
        );
        if let Some(crash) = self.crash.as_deref().and_then(crash_details) {
            let _ = write!(report, "\nCrash details: {crash}");
        }
        report
    }
}

/// Reads one of the descriptors of [`odyssey_protocol::usb_diagnostics`].
async fn read_diagnostic(device: &nusb::Device, index: u8) -> Option<String> {
    read_string(device, NonZeroU8::new(index)?).await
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

/// Older firmware can have another string at the same index, so one without the prefix is not a crash.
fn crash_details(descriptor: &str) -> Option<&str> {
    printable_text(descriptor.strip_prefix(CRASH_PREFIX)?)
}

#[cfg(test)]
mod tests {
    use super::{Descriptors, printable_text, product_serial, startup_phase};

    #[test]
    fn a_crash_adds_its_addresses_to_the_report() {
        let descriptors = Descriptors {
            product_serial: Some("ODY-SN:M-0001".into()),
            version: Some("1.2.3".into()),
            startup: Some("odyssey-startup-v1:Tracker loop started [ready]".into()),
            crash: Some(
                "odyssey-crash-v1:fault pc=0x0002f3a0 lr=0x00021b05 cfsr=0x00010000".into(),
            ),
        };
        assert_eq!(
            descriptors.report("0123456789ab"),
            "Product serial: M-0001\n\
             USB serial number: 0123456789ab\n\
             Firmware version: 1.2.3\n\
             Startup status: Tracker loop started [ready]\n\
             Crash details: fault pc=0x0002f3a0 lr=0x00021b05 cfsr=0x00010000"
        );
    }

    #[test]
    fn older_firmware_without_crash_details_gives_the_rest_of_the_report() {
        for crash in [
            None,
            Some("DFU"),
            Some("odyssey-crash-v1:"),
            Some("odyssey-crash-v1:\n"),
        ] {
            let descriptors = Descriptors {
                version: Some("1.2.3".into()),
                startup: Some("odyssey-startup-v1:Tracker loop started".into()),
                crash: crash.map(Into::into),
                ..Descriptors::default()
            };
            assert_eq!(
                descriptors.report("0123456789ab"),
                "USB serial number: 0123456789ab\n\
                 Firmware version: 1.2.3\n\
                 Startup status: Tracker loop started"
            );
        }
    }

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
