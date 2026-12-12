//! Runs one device's firmware update, outside any view's lifetime.
//!
//! The device's transport picks the path:
//!
//! - Wired (`Transport::Usb`), including a unit already in its bootloader: DFU
//!   over USB. This path can rewrite the bootloader and the net core, and it is
//!   the only one that can bring a unit's bootloader up to what Bluetooth updates
//!   need (`RADIO_OTA_MIN_BOOTLOADER` in `update_manager.rs`).
//! - ATS Lite over BLE through a mux dongle (`Transport::UsbMux`): radio OTA,
//!   [`run_radio_ota`]. Frames travel as OTA packets through the hub
//!   (`DeviceClient::exchange_ota`). It needs the unit to report a bootloader at
//!   that floor.
//!
//! A marker control board is not handled here. Its Bluetooth update runs inside
//! the hub (`odyssey-hub-server/src/accessories/ota.rs`). The dongle's own
//! firmware is updated by `dongle_task.rs`.
//! `odyssey_hub_server::firmware::ota` describes the radio session itself.

use std::future;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use backon::Retryable as _;
use eros::Context as _;
use futures::FutureExt as _;
use odyssey_hub_client::client::{Client, DeviceClient};
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware::ota::{
    self as host_ota, Images, LinkMtu, OtaTransport, VerifiedImage,
};
use odyssey_hub_server::firmware::{self, FirmwareManifest};

use super::dfu_session::DfuSession;
use super::downloads::{Downloads, published_release};
use super::netcore::wait_for_netcore_version;
use super::poll_window::{poll_window, ready};
use super::update_check::{desktop_version, format_version, is_in_bootloader};
use super::update_manager::{FirmwareUpdateManager, radio_ota_bootloader_version, semver_of};
use super::update_state::{FACTORY_UPDATE_BODY, FirmwareUpdateState};
use crate::runtime;

const REBOOT_SETTLE_DELAY: Duration = Duration::from_millis(500);
/// How long the device gets to reappear in application mode after flashing.
const APP_MODE_TIMEOUT: Duration = Duration::from_secs(15);
/// Allow the hub's control connection to read the returning application's version.
const APP_VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const APP_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// A unit updated over the radio has to be found and linked again after it reboots: the
/// hub backs off 10 s after a link ends, scans every few seconds, and a link takes up to
/// 30 s to open. Measured over the system adapter: 18 s.
const RADIO_RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);

/// Start a firmware update on the tokio runtime, outside any component's
/// lifetime. Does nothing when an update for the device is already running.
pub(super) fn start_firmware_update(
    manager: FirmwareUpdateManager,
    manifest: Option<FirmwareManifest>,
    device: Device,
    device_type: String,
    vid: u16,
    pid: u16,
    client: Option<Client>,
) {
    let device_uuid = device.uuid;

    // Two tasks driving DFU on one device would interleave their control
    // transfers and corrupt the download.
    let Some(claim) = manager.try_claim(device_uuid) else {
        tracing::warn!("Firmware update already running for {:02x?}", device_uuid);
        return;
    };

    // Keep both the transfer and its claim outside any component's lifetime.
    // Catch panics here because nobody awaits the detached task's handle.
    runtime::spawn(async move {
        let _claim = claim;
        let result = AssertUnwindSafe(run_firmware_update(
            &manager,
            manifest,
            device,
            device_type,
            vid,
            pid,
            client,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(eros::error!("The update stopped unexpectedly. Try again.")));

        if let Err(e) = result {
            tracing::error!("Firmware update failed: {e:?}");
            manager.set_state(
                device_uuid,
                FirmwareUpdateState::Failed(format!(
                    "Couldn't finish the firmware update. Follow the steps below. ({})",
                    crate::error_message(&e)
                )),
            );
        }
    });
}

async fn run_firmware_update(
    manager: &FirmwareUpdateManager,
    manifest: Option<FirmwareManifest>,
    device: Device,
    device_type: String,
    vid: u16,
    pid: u16,
    client: Option<Client>,
) -> eros::Result<()> {
    let session = DfuSession {
        manager,
        uuid: device.uuid,
        vid,
        pid,
    };

    let manifest = manifest.ok_or_else(|| {
        eros::error!("The list of updates isn't ready. Wait a moment and check for updates again.")
    })?;
    // Bootloaders and applications below the protocol floor cannot report a firmware version.
    if !is_in_bootloader(&device)
        && device.gate != DeviceGate::UpdateRequired
        && device.firmware_version == [0, 0, 0]
        && device.firmware_identity.known().is_none()
    {
        eros::bail!(
            "Couldn't read the installed firmware version. Check the USB cable is pushed in firmly, then try again."
        );
    }
    let reported_bootloader = if is_in_bootloader(&device) {
        firmware::read_bootloader_release_for_device(&device.uuid, vid, pid)
            .await
            .map_err(|error| eros::error!("Couldn't read the version of update mode. Check the USB cable is pushed in firmly, then try again. ({error})"))?
    } else {
        semver_of(device.bootloader_version)
    };
    if is_in_bootloader(&device) && device_type == "atslite1" && reported_bootloader.is_none() {
        eros::bail!(
            "Couldn't check update mode on this ATS Lite. Its firmware hasn't changed. Contact Odyssey support."
        );
    }
    let running_netcore =
        semver_of(device.netcore_version).unwrap_or(semver::Version::new(0, 0, 0));
    let offer = firmware::select_firmware_with_bootloader(
        &manifest,
        &device_type,
        &desktop_version(),
        &running_netcore,
        reported_bootloader.as_ref(),
    );
    let Some(firmware_entry) = offer.offered else {
        if offer.format_blocked.is_some() {
            eros::bail!("{FACTORY_UPDATE_BODY}");
        }
        eros::bail!(
            "Couldn't find firmware that both this device and the Odyssey app can use. Check for a newer version of the Odyssey app."
        );
    };
    let expected: FirmwareVersion = firmware_entry.version.parse().map_err(|error| {
        eros::error!(
            "Couldn't read the version of this firmware update. Contact Odyssey support. ({error})"
        )
    })?;
    if !is_in_bootloader(&device)
        && would_downgrade(
            device.firmware_identity.known(),
            device.firmware_version,
            &expected,
        )
    {
        eros::bail!(
            "This device runs newer firmware than this Odyssey app carries. Update the Odyssey app instead."
        );
    }

    // The net core is released separately from the application, so the entry
    // only says which release it was tested with. Whether it has to be written
    // is decided here, before anything is downloaded or detached, from the
    // release the hub last read. A reading of 0 means unknown (an application
    // too old to report one, a net core that does not answer, a device in the
    // bootloader) and is replaced whenever a release is published.
    //
    // With the current stage2 nothing reports the net core while the device is
    // in the bootloader, and a net core update leaves the device there until an
    // application is written. So `requires_netcore` is judged against what the
    // device already runs (the entry's own net core never counts). The net core
    // is written first and read back only after the new application runs. A
    // silently failed copy then shows up as an error telling the user to run
    // the update again.
    let published_netcore = published_release(firmware_entry, "net-core");
    let steps = firmware::plan_update_steps(
        &running_netcore,
        published_netcore.map(|(_, version)| version),
        &firmware_entry.requires_netcore,
    )?;
    tracing::info!("Update steps for {:02x?}: {:?}", session.uuid, steps);

    let over_radio = device.transport == Transport::UsbMux;
    session.set_state(FirmwareUpdateState::Downloading);
    let mut downloads = {
        let (device_type, entry, steps) =
            (device_type.clone(), firmware_entry.clone(), steps.clone());
        tokio::task::spawn_blocking(move || {
            Downloads::fetch(&device_type, &entry, &steps, over_radio)
        })
        .await
        .context("Reading the firmware stopped unexpectedly")??
    };
    if over_radio {
        let client = client
            .ok_or_else(|| eros::error!("Odyssey isn't ready yet. Wait a moment and try again."))?;
        return run_radio_ota(
            manager,
            client,
            device,
            &device_type,
            firmware_entry,
            &downloads,
        )
        .await;
    }

    session
        .ensure_bootloader(
            downloads.bootloader.as_ref(),
            &firmware_entry.requires_bootloader,
        )
        .await?;

    for step in steps {
        match step {
            firmware::UpdateStep::FlashNetCore => {
                let image = downloads.netcore.as_ref().ok_or_else(|| {
                    eros::error!("The update is missing the Bluetooth firmware file. Contact Odyssey support.")
                })?;
                session.flash_netcore(image).await?;
            }
            firmware::UpdateStep::VerifyNetCore => {
                let image = downloads.netcore.as_ref().ok_or_else(|| {
                    eros::error!("The Bluetooth firmware wasn't installed. Leave it plugged in and try again.")
                })?;
                session.set_state(FirmwareUpdateState::VerifyingNetCore);
                wait_for_netcore_version(manager, session.uuid, &image.version).await?;
            }
            firmware::UpdateStep::WriteApplication => {
                session
                    .write_application(
                        &mut downloads,
                        &firmware_entry.requires_bootloader,
                        expected,
                    )
                    .await?;
            }
        }
    }

    tracing::info!("Firmware update complete!");
    session.set_state(FirmwareUpdateState::Complete);
    Ok(())
}

/// Updates an ATS Lite over Bluetooth, with the images already downloaded.
///
/// Refuses unless the unit reports a bootloader at the floor; see
/// `RADIO_OTA_MIN_BOOTLOADER`. The reported version is what `send` checks the
/// entry's `requires_bootloader` against. Unlike the DFU path this ignores the update-step plan: `send`
/// decides from the unit's own status whether the net core is written.
async fn run_radio_ota(
    manager: &FirmwareUpdateManager,
    client: Client,
    device: Device,
    device_type: &str,
    entry: &firmware::FirmwareEntry,
    downloads: &Downloads,
) -> eros::Result<()> {
    let known_bootloader_floor = radio_ota_bootloader_version(&device).ok_or_else(|| {
        eros::error!(
            "This tracker needs a USB update before it can update over Bluetooth. Plug in the USB cable and try again."
        )
    })?;
    let app_version: FirmwareVersion = entry.version.parse().map_err(|_unreadable| {
        eros::error!("Couldn't read the version of this firmware update. Contact Odyssey support.")
    })?;
    let application = |name: &'static str| {
        downloads
            .applications
            .get(name)
            .zip(entry.files.get(name))
            .map(|(image, file)| VerifiedImage {
                bytes: &image.data,
                manifest: file,
            })
    };
    let netcore = downloads
        .netcore
        .as_ref()
        .zip(entry.files.get("net-core"))
        .map(|(image, file)| VerifiedImage {
            bytes: &image.data,
            manifest: file,
        });
    let mut transport = RadioOtaTransport {
        client: client.clone(),
        device: client.device(device.clone()),
        uuid: device.uuid,
    };
    host_ota::send(
        &mut transport,
        LinkMtu::Packet,
        entry,
        Images {
            device_type,
            application: application("app"),
            app_a: application("app-a"),
            app_b: application("app-b"),
            netcore,
            app_version,
            running_netcore: device.netcore_version,
            known_bootloader_floor: &known_bootloader_floor,
        },
    )
    .await?;
    manager.set_state(device.uuid, FirmwareUpdateState::Complete);
    Ok(())
}

/// Carries OTA frames through the hub's `exchange_ota` RPC and watches the
/// hub's device list for the unit to come back on the new versions.
struct RadioOtaTransport {
    client: Client,
    device: DeviceClient,
    uuid: [u8; 6],
}

impl OtaTransport for RadioOtaTransport {
    async fn exchange(
        &mut self,
        frame: &[u8],
    ) -> Result<[u8; odyssey_protocol::ota::STATUS_LEN], String> {
        self.device
            .exchange_ota(frame.to_vec())
            .await
            .map_err(|error| error.to_string())
    }

    async fn verify_reconnected(
        &mut self,
        app_version: &FirmwareVersion,
        netcore_version: Option<&FirmwareVersion>,
    ) -> Result<bool, String> {
        let deadline = tokio::time::Instant::now() + RADIO_RECONNECT_TIMEOUT;
        loop {
            if let Ok(devices) = self.client.get_device_list().await
                && devices.iter().any(|device| {
                    device.uuid == self.uuid
                        && device.firmware_identity == *app_version
                        && netcore_version.is_none_or(|running| device.netcore_version == *running)
                })
            {
                return Ok(true);
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(false);
            }
            tokio::time::sleep(APP_VERSION_POLL_INTERVAL).await;
        }
    }
}

impl DfuSession<'_> {
    /// Detach into the bootloader if needed, update the bootloader when the release
    /// calls for it, write the application to the inactive bank, and wait for the
    /// device to come back running it.
    async fn write_application(
        &self,
        downloads: &mut Downloads,
        requires_bootloader: &semver::Version,
        expected: FirmwareVersion,
    ) -> eros::Result<()> {
        self.ensure_bootloader(downloads.bootloader.as_ref(), requires_bootloader)
            .await?;

        let (slot_name, slot_file, alt) =
            firmware::determine_target_slot_for_device(&self.uuid, self.vid, self.pid)
                .context("Failed to determine target slot")?;

        tracing::info!(
            "Target slot: {} (alt {}), firmware file: {}",
            slot_name,
            alt,
            slot_file
        );

        let firmware_data = downloads.applications.remove(slot_file).ok_or_else(|| {
            eros::error!("A firmware file is missing. Contact Odyssey support. ({slot_file})")
        })?;

        tracing::info!("Flashing firmware to {}", slot_name);
        self.flash_with_progress(
            slot_name,
            alt,
            &firmware_data.data,
            &firmware_data.metadata,
            "Firmware installation",
            |progress, total| FirmwareUpdateState::Flashing { progress, total },
        )
        .await?;

        self.set_state(FirmwareUpdateState::Rebooting);
        tracing::info!("Waiting for device to reboot...");
        tokio::time::sleep(REBOOT_SETTLE_DELAY).await;

        self.set_state(FirmwareUpdateState::Verifying);
        tracing::info!("Verifying firmware update...");

        if self.wait_for_app_mode(APP_MODE_TIMEOUT).await {
            // Enumeration alone also succeeds when the bootloader rejected the
            // new image and fell back to the old application.
            let mut last_version = None;
            let reported = (|| {
                last_version = reported_application_version(&self.manager.devices(), self.uuid);
                future::ready(ready(last_version.as_ref().is_some_and(
                    |(core, identity)| {
                        *core == expected.core
                            && identity.is_none_or(|reported| reported == expected)
                    },
                )))
            })
            .retry(poll_window(APP_VERSION_TIMEOUT, APP_VERSION_POLL_INTERVAL))
            .await;
            if reported.is_ok() {
                tracing::info!("Device reconnected running application {expected}");
                return Ok(());
            }
            Err(eros::error!(
                "It restarted, but isn't reporting firmware {expected}. Leave it plugged in and try again. (Last version reported: {})",
                last_version.as_ref().map_or_else(
                    || "unknown".to_string(),
                    |(core, identity)| identity
                        .map_or_else(|| format_version(*core), |version| version.to_string())
                )
            ))
        } else {
            // The byte count above only proves the host finished feeding the
            // writer, so a device that never comes back is the one signal left
            // that the new image is not running.
            Err(eros::error!(
                "It didn't come back after {} seconds. It may still be in update mode. \
                 Leave it plugged in and try again.",
                APP_MODE_TIMEOUT.as_secs()
            ))
        }
    }
}

/// Verify the requested unit's live control connection or DFU-only USB runtime descriptor.
fn reported_application_version(
    devices: &[Device],
    uuid: [u8; 6],
) -> Option<([u32; 3], Option<FirmwareVersion>)> {
    devices
        .iter()
        .find(|device| {
            device.uuid == uuid && (device.control || device.dfu == DfuMode::Application)
        })
        .map(|device| (device.firmware_version, device.firmware_identity.known()))
}

/// Whether `expected` is older than what the device runs. Local Dev builds are
/// replaced by any packaged release, as the Devices row offers them.
fn would_downgrade(
    installed: Option<FirmwareVersion>,
    reported: [u32; 3],
    expected: &FirmwareVersion,
) -> bool {
    match installed {
        Some(installed) => {
            installed.channel != odyssey_hub_common::firmware_version::FirmwareChannel::Dev
                && *expected < installed
        }
        None => reported != [0; 3] && expected.core < reported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_bundle_is_refused_at_the_flash_boundary() {
        let v = |text: &str| text.parse::<FirmwareVersion>().unwrap();
        let older = v("0.1.1-nightly.20261111.t010000.g000000000001");
        let newer = v("0.1.1-nightly.20261111.t020000.g000000000002");
        assert!(would_downgrade(Some(newer), [0, 1, 1], &older));
        assert!(!would_downgrade(Some(older), [0, 1, 1], &newer));
        assert!(!would_downgrade(Some(newer), [0, 1, 1], &newer));
        assert!(!would_downgrade(
            Some(v("9.9.9-dev+gabcdef012345")),
            [9, 9, 9],
            &older
        ));
        assert!(would_downgrade(None, [0, 2, 0], &older));
        assert!(!would_downgrade(None, [0, 0, 0], &older));
    }
}
