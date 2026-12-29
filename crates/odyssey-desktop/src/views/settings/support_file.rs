//! The support file: one zip with the app's logs and what it knows about this computer and the
//! Odyssey devices on it. It is only written when the user asks for it, to the place they choose.

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};
use std::path::PathBuf;

use gpui::{AnyElement, Context, IntoElement as _, ParentElement as _, Styled as _, div};
use odyssey_hub_client::client::DongleInfo;
use odyssey_hub_common::device::Device;
use zip::write::SimpleFileOptions;

use super::{SettingsView, usb_diagnostics};
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card, card_title};
use crate::hub::HubHandle;
use crate::theme::Palette;
use crate::views::device_label::{device_type, format_address, transport_name};
use crate::{logging, runtime};

/// What became of the last support file.
#[derive(Default)]
pub(super) enum SupportFile {
    #[default]
    None,
    Saving,
    Saved(PathBuf),
    Failed(String),
}

impl SettingsView {
    pub(super) fn support_file_card(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let saving = matches!(self.support_file, SupportFile::Saving);
        let outcome = match &self.support_file {
            SupportFile::None | SupportFile::Saving => None,
            SupportFile::Saved(path) => {
                let text = format!("Saved to {}.", path.display());
                Some(alert(AlertKind::Success, p, text).into_any_element())
            }
            SupportFile::Failed(error) => {
                let text = format!("Couldn't save the file. Choose another folder. ({error})");
                Some(alert(AlertKind::Danger, p, text).into_any_element())
            }
        };
        card(p)
            .gap_2()
            .child(card_title(p, "Support"))
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Save the app's logs and the versions of your system, trackers and dongles in one \
                 file to send to Odyssey support. The logs can contain the names of your trackers.",
            ))
            .child(
                div().flex().child(
                    button(
                        "save-support-file",
                        "Save support file",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(saving)
                    .on_click(cx.listener(|this, _, _, cx| this.save_support_file(cx))),
                ),
            )
            .children(outcome)
            .into_any_element()
    }

    fn save_support_file(&mut self, cx: &mut Context<Self>) {
        let hub = cx.global::<HubHandle>().0.read(cx);
        let mut details = details(&hub.devices, &hub.dongles);
        self.support_file = SupportFile::Saving;
        cx.notify();
        let save = runtime::spawn(async move {
            let Some(target) = rfd::AsyncFileDialog::new()
                .set_file_name("odyssey-support.zip")
                .add_filter("Zip archive", &["zip"])
                .save_file()
                .await
            else {
                return SupportFile::None;
            };
            let _ = write!(
                details,
                "\nUSB diagnostics\n{}\n",
                usb_diagnostics::read_diagnostics().await
            );
            match write(&target, details).await {
                Ok(()) => SupportFile::Saved(target.path().to_path_buf()),
                Err(error) => SupportFile::Failed(crate::error_message(&error)),
            }
        });
        cx.spawn(async move |this, cx| {
            let outcome = save
                .await
                .unwrap_or_else(|error| SupportFile::Failed(error.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.support_file = outcome;
                cx.notify();
            });
        })
        .detach();
    }
}

async fn write(target: &rfd::FileHandle, details: String) -> eros::Result<()> {
    let file = runtime::spawn_blocking(move || pack(&details, &logs())).await??;
    target.write(&file).await?;
    Ok(())
}

/// The app, the system, and what the hub knows about the devices.
fn details(devices: &[Device], dongles: &[DongleInfo]) -> String {
    let mut text = format!("{}\n\nDevices\n", logging::about());
    for device in devices {
        let _ = writeln!(
            text,
            "{} {} over {}: firmware {}, radio {}, bootloader {}, {:?}, {}",
            device_type(device),
            format_address(device.uuid),
            transport_name(device.transport),
            device.firmware_identity,
            device.netcore_version,
            device.bootloader_version,
            device.gate,
            if device.events_connected {
                "sends data"
            } else {
                "sends no data"
            },
        );
    }
    text.push_str("\nDongles\n");
    for dongle in dongles {
        let _ = writeln!(
            text,
            "{}: firmware {}, {:?}, {} connected, {} paired",
            dongle.id,
            dongle.firmware_identity,
            dongle.state,
            dongle.connected_devices.len(),
            dongle.bonded_trackers.len(),
        );
    }
    text
}

/// The logs with their file names. One that can't be read says why.
fn logs() -> Vec<(String, String)> {
    let home = std::env::home_dir().map(|home| home.display().to_string());
    logging::files()
        .into_iter()
        .map(|path| {
            let log = match std::fs::read(&path) {
                Ok(log) => String::from_utf8_lossy(&log).into_owned(),
                Err(error) => format!("Couldn't read this log: {error}\n"),
            };
            let name = path.file_name().unwrap_or_default().display().to_string();
            (name, without_home(&log, home.as_deref()))
        })
        .collect()
}

/// `log` without the home folder, whose name is often that of its owner. Some lines have paths with
/// each backslash doubled.
fn without_home(log: &str, home: Option<&str>) -> String {
    match home.filter(|home| home.len() > 1) {
        Some(home) => log
            .replace(&home.replace('\\', "\\\\"), "~")
            .replace(home, "~"),
        None => log.to_owned(),
    }
}

fn pack(details: &str, logs: &[(String, String)]) -> eros::Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let details = ("details.txt", details);
    let logs = logs.iter().map(|(name, log)| (name.as_str(), log.as_str()));
    for (name, text) in std::iter::once(details).chain(logs) {
        zip.start_file(name, SimpleFileOptions::default())?;
        zip.write_all(text.as_bytes())?;
    }
    Ok(zip.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;

    #[test]
    fn the_file_has_the_details_and_every_log() {
        let mut tracker = crate::test_app::tracker([0xC0, 1, 2, 3, 4, 5]);
        tracker.name = Device::name_bytes("Somebody's tracker");
        let details = details(&[tracker], &[]);
        assert!(details.contains("ATS Lite1 C0:01:02:03:04:05 over USB"));
        assert!(!details.contains("Somebody"), "{details}");

        let logs = [("latest.log".to_owned(), "a line\n".to_owned())];
        let file = pack(&details, &logs).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
        let mut read = |name| {
            let mut text = String::new();
            zip.by_name(name)
                .unwrap()
                .read_to_string(&mut text)
                .unwrap();
            text
        };
        assert_eq!(read("details.txt"), details);
        assert_eq!(read("latest.log"), "a line\n");
    }

    #[test]
    fn the_logs_do_not_tell_whose_computer_it_is() {
        let log = r#"in C:\Users\Sam\AppData and "C:\\Users\\Sam\\AppData""#;
        assert_eq!(
            without_home(log, Some(r"C:\Users\Sam")),
            r#"in ~\AppData and "~\\AppData""#
        );
        assert_eq!(without_home("/a/b", Some("/")), "/a/b");
    }
}
