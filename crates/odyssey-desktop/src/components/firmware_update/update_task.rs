//! Runs one device's firmware update, outside any view's lifetime.
//!
//! The device and its mode pick the path:
//!
//! - A wired ATS Lite (`Transport::Usb`) running an application that offers nRF DFU data
//!   objects: the app stages the images, [`run_ota`], and the unit installs them when it
//!   resets. Begin, Commit, and confirmation travel as OTA frames through the hub
//!   (`DeviceClient::exchange_ota`). Image data travels as nRF DFU objects
//!   (`DeviceClient::write_ota_object`). The unit has to report a bootloader at the OTA
//!   floor (`RADIO_OTA_MIN_BOOTLOADER` in `update_manager.rs`), and a release that needs a
//!   newer stage2 bootloader carries one that OTA stages first.
//! - Any other wired ATS Lite, including one in its stage2 bootloader: DFU over USB.
//!   This is recovery. It writes stage2 only when the unit reports an older one than the
//!   bundle, the net core unless the unit reports the bundled one, and always the
//!   application. A unit that comes back in the bootloader with a record of an
//!   unfinished update (`update_record.rs`) continues without a click,
//!   [`resume_firmware_update`].
//!   Stage2 refuses a net-core or bootloader write until the booted application has
//!   confirmed it to stage1. The net core is then installed over OTA after the application
//!   runs and confirms its boot.
//!
//! A tracker reached only through a dongle has to be plugged in first.
//!
//! A marker control board is not handled here. Its Bluetooth update runs inside
//! the hub (`odyssey-hub-server/src/accessories/ota.rs`). The dongle's own
//! firmware is updated by `dongle_task.rs`.
//! `odyssey_hub_server::firmware::ota` describes the OTA session itself.

use std::future;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use backon::Retryable as _;
use eros::Context as _;
use futures::FutureExt as _;
use odyssey_hub_client::client::{Client, DeviceClient};
use odyssey_hub_common::config::{FirmwareFailure, UpdateImage};
use odyssey_hub_common::device::{
    Availability, Device, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_hub_server::firmware::ota::{
    self as host_ota, Expected, Images, LinkMtu, OtaError, OtaTransport, VerifiedImage,
};
use odyssey_hub_server::firmware::{self, FirmwareManifest};
use odyssey_protocol::ota::Image;

use super::dfu_session::{DfuSession, Flashed};
use super::downloads::{Downloads, published_release};
use super::netcore::wait_for_netcore_version;
use super::poll_window::{poll_window, ready};
use super::update_check::{
    desktop_version, format_version, is_ats_lite, is_in_bootloader, ota_can_carry_bootloader,
};
use super::update_manager::{
    FirmwareUpdateManager, UpdateClaim, radio_ota_bootloader_version, semver_of,
};
use super::update_state::{FACTORY_UPDATE_BODY, FirmwareUpdateState};
use crate::runtime;

const REBOOT_SETTLE_DELAY: Duration = Duration::from_millis(500);
/// How long the device gets to reappear in application mode after flashing.
const APP_MODE_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the hub's control connection gets to read the returning application's version.
const APP_VERSION_TIMEOUT: Duration = Duration::from_secs(15);
const APP_VERSION_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// How long a unit updated over OTA gets to come back after it reboots.
///
/// A unit updated over the radio has to be found and linked again after it reboots: the
/// hub backs off 10 s after a link ends, scans every few seconds, and a link takes up to
/// 30 s to open. Measured over the system adapter: 18 s. A wired unit re-enumerates and
/// the hub opens it again, and a bootloader round adds stage1's trial swap of the new
/// stage2 before the unit reports. Neither is measured, and both are assumed to fit in the
/// radio bound.
const OTA_RECONNECT_TIMEOUT: Duration = Duration::from_secs(90);

/// Starts a firmware update on the tokio runtime, outside any component's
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
    let job = {
        let manager = manager.clone();
        async move {
            run_firmware_update(
                &manager,
                UpdateJob {
                    manifest,
                    device,
                    device_type,
                    vid,
                    pid,
                    client,
                },
                Trigger::Click,
            )
            .await
        }
    };
    spawn_claimed(claim, manager, device_uuid, job);
}

/// Continues the update of a unit that came back in stage2 DFU mode with a record, without a
/// click.
///
/// Does nothing when an update for the device is already running, or when the release
/// this build offers is not the one the record names.
pub(super) fn resume_firmware_update(
    manager: FirmwareUpdateManager,
    device: Device,
    device_type: String,
    vid: u16,
    pid: u16,
) {
    let device_uuid = device.uuid;
    let Some(claim) = manager.try_claim(device_uuid) else {
        return;
    };
    let job = {
        let manager = manager.clone();
        async move {
            let manifest = tokio::task::spawn_blocking(firmware::load_manifest)
                .await
                .context("Reading the firmware stopped unexpectedly")?
                .map_err(|error| {
                    eros::error!("Couldn't read the firmware this app carries. ({error})")
                })?;
            run_firmware_update(
                &manager,
                UpdateJob {
                    manifest: Some(manifest),
                    device,
                    device_type,
                    vid,
                    pid,
                    client: None,
                },
                Trigger::Resume,
            )
            .await
        }
    };
    spawn_claimed(claim, manager, device_uuid, job);
}

/// Runs `job` with its claim outside any component's lifetime. Panics are caught here because
/// nobody awaits the detached task's handle.
fn spawn_claimed(
    claim: UpdateClaim,
    manager: FirmwareUpdateManager,
    device_uuid: [u8; 6],
    job: impl Future<Output = eros::Result<()>> + Send + 'static,
) {
    runtime::spawn(async move {
        let _claim = claim;
        let result = AssertUnwindSafe(job)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Err(eros::error!("An unknown error occurred.")));

        if let Err(e) = result {
            tracing::error!("Firmware update failed: {e:?}");
            // An update that wrote nothing leaves nothing to resume.
            if manager
                .records()
                .get(device_uuid)
                .is_some_and(|record| record.written.is_empty())
            {
                manager.records().clear(device_uuid);
            }
            manager.set_state(
                device_uuid,
                FirmwareUpdateState::Failed(format!(
                    "The update stopped before it could be completed. ({})",
                    crate::error_message(&e)
                )),
            );
        }
    });
}

/// What starts an update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trigger {
    Click,
    /// A unit in stage2 DFU mode with a record, started by the app itself. It installs
    /// only the release the record names, and ends quietly when there is none.
    Resume,
}

/// Whether the hub can write image data to `device` as nRF DFU objects: its application
/// offers them, and the hub's events link, which carries the update, is the USB cable.
fn takes_nrf_dfu(device: &Device) -> bool {
    device.availability.firmware_update == Availability::Available
        && device.events_transport == EventsTransport::Wired
}

/// Whether the app's OTA receiver carries the update of `device`, as opposed to stage2 DFU.
///
/// Only a wired ATS Lite that [`takes_nrf_dfu`] does, and only when it reports a bootloader
/// at the OTA floor (`RADIO_OTA_MIN_BOOTLOADER`) and OTA can bring that bootloader up to
/// what `entry` needs.
fn updates_over_ota(device: &Device, device_type: &str, entry: &firmware::FirmwareEntry) -> bool {
    !is_in_bootloader(device)
        && device.transport == Transport::Usb
        && is_ats_lite(device_type)
        && device.control
        && takes_nrf_dfu(device)
        && radio_ota_bootloader_version(device)
            .is_some_and(|installed| ota_can_carry_bootloader(entry, &installed))
}

/// One update to run: the unit, what it is, and what the update needs from the app.
struct UpdateJob {
    manifest: Option<FirmwareManifest>,
    device: Device,
    device_type: String,
    vid: u16,
    pid: u16,
    client: Option<Client>,
}

async fn run_firmware_update(
    manager: &FirmwareUpdateManager,
    job: UpdateJob,
    trigger: Trigger,
) -> eros::Result<()> {
    let UpdateJob {
        manifest,
        device,
        device_type,
        vid,
        pid,
        client,
    } = job;
    let session = DfuSession {
        manager,
        uuid: device.uuid,
        vid,
        pid,
    };

    let manifest = manifest.ok_or_else(|| {
        eros::error!("The list of updates isn't ready. Wait a moment and check for updates again.")
    })?;
    let in_bootloader = is_in_bootloader(&device);
    // Bootloaders and applications below the protocol floor cannot report a firmware version.
    if !in_bootloader
        && device.gate != DeviceGate::UpdateRequired
        && device.firmware_version == [0, 0, 0]
        && device.firmware_identity.known().is_none()
    {
        eros::bail!(
            "Couldn't read the installed firmware version. Make sure the USB cable is pushed in firmly, then try again."
        );
    }
    let dfu_report = if in_bootloader {
        Some(
            firmware::read_dfu_report_for_device(&device.uuid, vid, pid)
                .await
                .map_err(|error| eros::error!("Couldn't read the version of update mode. Make sure the USB cable is pushed in firmly, then try again. ({error})"))?,
        )
    } else {
        None
    };
    let reported_bootloader = match &dfu_report {
        Some(report) => report.bootloader.clone(),
        None => semver_of(device.bootloader_version),
    };
    if in_bootloader && device_type == "atslite1" && reported_bootloader.is_none() {
        eros::bail!(
            "Couldn't check update mode on this ATS Lite. Its firmware hasn't changed. Contact Odyssey support."
        );
    }
    // A unit in stage2 reports the net core it last installed or saw running there. A running
    // application reports it in its `Hello`.
    let reported_netcore = match &dfu_report {
        Some(report) => semver_of(report.netcore),
        None => semver_of(device.netcore_version),
    };
    let running_netcore = reported_netcore
        .clone()
        .unwrap_or(semver::Version::new(0, 0, 0));
    let offer = firmware::select_firmware_with_bootloader(
        &manifest,
        &device_type,
        &desktop_version(),
        &running_netcore,
        reported_bootloader.as_ref(),
    );
    let Some(firmware_entry) = offer.offered else {
        if trigger == Trigger::Resume {
            return Ok(());
        }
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
    if !in_bootloader
        && would_downgrade(
            device.firmware_identity.known(),
            device.firmware_version,
            &expected,
        )
    {
        eros::bail!(
            "This device has newer firmware than this version of the Odyssey app includes. Update the Odyssey app instead."
        );
    }
    let records = manager.records();
    if trigger == Trigger::Resume
        && (records
            .get(session.uuid)
            .is_none_or(|record| record.app_version != firmware_entry.version)
            || records
                .failure(session.uuid, &firmware_entry.version)
                .is_some())
    {
        tracing::info!(
            "Not resuming {:02x?}: this app offers {}, not the release it started",
            session.uuid,
            firmware_entry.version
        );
        return Ok(());
    }
    records.begin(session.uuid, &firmware_entry.version);
    let already_written = records
        .get(session.uuid)
        .map_or_default(|record| record.written);

    // The net core is released separately from the application, so the entry
    // only says which release it was tested with. Whether it has to be written
    // is decided here, before anything is downloaded or detached, from the
    // release the hub last read. A reading of 0 means unknown (an application
    // too old to report one, a net core that does not answer) and is replaced
    // whenever a release is published.
    //
    // A unit in the bootloader reports its net core there, and recovery writes
    // the published one unless that is what it reports. An unfinished update
    // that already wrote the net core does not write it again. A net core update
    // leaves the device in the bootloader until an application is written. So
    // `requires_netcore` is judged against what the device already runs (the
    // entry's own net core never counts). The net core is written first and read
    // back only after the new application runs. A silently failed copy then
    // shows up as an error telling the user to run the update again.
    let published_netcore = published_release(firmware_entry, "net-core");
    let published_version = published_netcore.map(|(_, version)| version);
    let mut steps = if in_bootloader {
        firmware::plan_recovery_steps(
            reported_netcore.as_ref(),
            published_version,
            &firmware_entry.requires_netcore,
        )?
    } else {
        firmware::plan_update_steps(
            &running_netcore,
            published_version,
            &firmware_entry.requires_netcore,
        )?
    };
    if in_bootloader && already_written.contains(&UpdateImage::NetCore) {
        steps.retain(|step| *step != firmware::UpdateStep::FlashNetCore);
    }
    tracing::info!("Update steps for {:02x?}: {:?}", session.uuid, steps);

    let over_ota = updates_over_ota(&device, &device_type, firmware_entry);
    session.set_state(FirmwareUpdateState::Downloading);
    let mut downloads = {
        let (device_type, entry, steps) =
            (device_type.clone(), firmware_entry.clone(), steps.clone());
        tokio::task::spawn_blocking(move || {
            Downloads::fetch(&device_type, &entry, &steps, over_ota)
        })
        .await
        .context("Reading the firmware stopped unexpectedly")??
    };
    if over_ota {
        let client = client
            .ok_or_else(|| eros::error!("Odyssey isn't ready yet. Wait a moment and try again."))?;
        return run_ota(
            manager,
            client,
            device,
            &device_type,
            firmware_entry,
            &downloads,
        )
        .await;
    }

    // Stage2 refuses the net core and the bootloader while stage1 has not confirmed the
    // running stage2. Update mode then keeps what it has, the application is written, and
    // the net core follows over OTA once that application runs and confirms.
    if session
        .ensure_bootloader(
            downloads.bootloader.as_ref(),
            &firmware_entry.requires_bootloader,
            is_ats_lite(&device_type),
        )
        .await?
        == Flashed::Refused
    {
        downloads.bootloader = None;
    }

    let mut netcore_deferred = false;
    for step in steps {
        match step {
            firmware::UpdateStep::FlashNetCore => {
                let image = downloads.netcore.as_ref().ok_or_else(|| {
                    eros::error!("The update is missing the Bluetooth firmware file. Contact Odyssey support.")
                })?;
                netcore_deferred = session.flash_netcore(image).await? == Flashed::Refused;
            }
            firmware::UpdateStep::VerifyNetCore if netcore_deferred => {}
            firmware::UpdateStep::VerifyNetCore => {
                // A resumed update that wrote the net core before has no image of it here.
                let version =
                    published_version.context("The update names no Bluetooth firmware version")?;
                session.set_state(FirmwareUpdateState::VerifyingNetCore);
                wait_for_netcore_version(manager, session.uuid, version).await?;
            }
            firmware::UpdateStep::WriteApplication => {
                session
                    .write_application(
                        &mut downloads,
                        &firmware_entry.requires_bootloader,
                        expected,
                        is_ats_lite(&device_type),
                    )
                    .await?;
            }
        }
    }

    if is_ats_lite(&device_type) {
        let client = client
            .or_else(|| manager.client())
            .ok_or_else(|| eros::error!("Odyssey isn't ready yet. Wait a moment and try again."))?;
        let app = manager
            .devices()
            .into_iter()
            .find(|device| {
                device.uuid == session.uuid && device.control && !is_in_bootloader(device)
            })
            .context("The tracker disconnected before confirming the update.")?;
        if netcore_deferred {
            session.set_state(FirmwareUpdateState::FinishingNetCore);
            return run_ota(
                manager,
                client,
                app,
                &device_type,
                firmware_entry,
                &downloads,
            )
            .await;
        }
        session.set_state(FirmwareUpdateState::Verifying);
        let mut transport = HubOtaTransport {
            manager,
            uuid: session.uuid,
            device: client.device(app),
            client,
        };
        let result = host_ota::query_until_ready(&mut transport).await;
        return finish_update(manager, session.uuid, firmware_entry, result.map(|_| ()));
    }
    finish_update(manager, session.uuid, firmware_entry, Ok(()))
}

fn finish_update(
    manager: &FirmwareUpdateManager,
    uuid: [u8; 6],
    entry: &firmware::FirmwareEntry,
    result: Result<(), OtaError>,
) -> eros::Result<()> {
    if matches!(result, Err(OtaError::SensorFailed)) {
        manager
            .records()
            .fail(uuid, &entry.version, FirmwareFailure::MotionSensor);
    }
    result?;
    tracing::info!("Firmware update complete!");
    manager.records().clear_failure(uuid);
    manager.records().clear(uuid);
    manager.set_state(uuid, FirmwareUpdateState::Complete);
    Ok(())
}

/// Updates an ATS Lite through its OTA receiver, with the images already downloaded.
///
/// Refuses unless the unit reports a bootloader at the floor
/// (`RADIO_OTA_MIN_BOOTLOADER`). The reported version is what `send` checks the
/// entry's `requires_bootloader` against, and a release that needs a newer one is
/// preceded by a round that stages the release's stage2 bootloader. Unlike the DFU
/// path this ignores the update-step plan: `send` decides from the unit's own status
/// whether the net core is written.
async fn run_ota(
    manager: &FirmwareUpdateManager,
    client: Client,
    device: Device,
    device_type: &str,
    entry: &firmware::FirmwareEntry,
    downloads: &Downloads,
) -> eros::Result<()> {
    let known_bootloader_floor = radio_ota_bootloader_version(&device).ok_or_else(|| {
        eros::error!(
            "This tracker needs a USB update before it can update over Bluetooth. Connect it to this computer using the USB cable, then try again."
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
    let bootloader = downloads
        .bootloader
        .as_ref()
        .zip(entry.files.get("stage2-bootloader"))
        .map(|(image, file)| VerifiedImage {
            bytes: &image.data,
            manifest: file,
        });
    let mut transport = HubOtaTransport {
        manager,
        client: client.clone(),
        device: client.device(device.clone()),
        uuid: device.uuid,
    };
    let sent = host_ota::send(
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
            bootloader,
            running_app: device.firmware_identity,
        },
    )
    .await;
    finish_update(manager, device.uuid, entry, sent)
}

/// How long a stage2 trial may take to be confirmed: the application waits for tracking,
/// Bluetooth and a 10 s trial grace before it confirms.
const TRIAL_CONFIRM_TIMEOUT: Duration = Duration::from_secs(45);
const TRIAL_POLL_INTERVAL: Duration = Duration::from_millis(500);
/// An application the hub lists without control (one that needs this very update) has no OTA
/// status to ask, so the trial is given time instead: startup, then the 10 s trial grace. The
/// bootloader read-back afterwards decides whether it was enough.
pub(super) const UNCONTROLLED_CONFIRM_WAIT: Duration = Duration::from_secs(20);
/// The wait after a read-back showed the previous attempt was reverted.
pub(super) const UNCONTROLLED_CONFIRM_RETRY_WAIT: Duration = Duration::from_secs(60);

impl DfuSession<'_> {
    /// Waits until the application running after a stage2 swap has confirmed it to stage1.
    /// Taking the unit back into update mode before then makes stage1 revert the swap. Only
    /// the application's own USB return counts: the same unit may also appear over Bluetooth.
    pub(super) async fn await_trial_confirmed(
        &self,
        uncontrolled_wait: Duration,
    ) -> eros::Result<()> {
        self.set_state(FirmwareUpdateState::Verifying);
        let deadline = tokio::time::Instant::now() + TRIAL_CONFIRM_TIMEOUT;
        let (client, app) = loop {
            if let Some(client) = self.manager.client()
                && let Some(app) = self.manager.devices().into_iter().find(|device| {
                    device.uuid == self.uuid
                        && device.transport == Transport::Usb
                        && !is_in_bootloader(device)
                })
            {
                break (client, app);
            }
            if tokio::time::Instant::now() >= deadline {
                eros::bail!(
                    "The tracker didn't start after installing update mode. Leave it plugged in and try again."
                );
            }
            tokio::time::sleep(TRIAL_POLL_INTERVAL).await;
        };
        if !app.control {
            tokio::time::sleep(uncontrolled_wait).await;
            return Ok(());
        }
        let mut transport = HubOtaTransport {
            manager: self.manager,
            uuid: self.uuid,
            device: client.device(app),
            client,
        };
        match host_ota::query_until_ready(&mut transport).await {
            Ok(_) => Ok(()),
            Err(OtaError::SensorFailed) => eros::bail!(
                "The tracker's motion sensor didn't start, so it rolled back update mode. Contact Odyssey support."
            ),
            Err(error) => Err(eros::error!(
                "The tracker didn't confirm update mode ({error}). Leave it plugged in and try again."
            )),
        }
    }
}

/// Carries OTA frames through the hub's `exchange_ota` RPC and watches the
/// hub's device list for the unit to come back on the new versions.
struct HubOtaTransport<'a> {
    manager: &'a FirmwareUpdateManager,
    client: Client,
    device: DeviceClient,
    uuid: [u8; 6],
}

impl OtaTransport for HubOtaTransport<'_> {
    async fn exchange(
        &mut self,
        frame: &[u8],
    ) -> Result<[u8; odyssey_protocol::ota::STATUS_LEN], String> {
        self.device
            .exchange_ota(frame.to_vec())
            .await
            .map_err(|error| error.to_string())
    }

    async fn send_data(
        &mut self,
        image: Image,
        bytes: &[u8],
        _chunk_size: usize,
    ) -> Result<(), OtaError> {
        let total =
            u32::try_from(bytes.len()).map_err(|_overflow| OtaError::InvalidImage("image"))?;
        let report = |progress| {
            let total = bytes.len();
            let state = if image == Image::NetCore {
                FirmwareUpdateState::FlashingNetCore { progress, total }
            } else {
                FirmwareUpdateState::Flashing { progress, total }
            };
            self.manager.set_state(self.uuid, state);
        };
        report(0);
        for (offset, object, crc) in odyssey_protocol::ota::nrf_dfu::objects(bytes) {
            let wire_offset =
                u32::try_from(offset).map_err(|_overflow| OtaError::InvalidImage("image"))?;
            self.device
                .write_ota_object(total, wire_offset, object.to_vec(), crc)
                .await
                .map_err(|error| OtaError::Transport(error.to_string()))?;
            report(offset + object.len());
        }
        Ok(())
    }

    async fn verify_reconnected(&mut self, expected: Expected<'_>) -> Result<bool, String> {
        self.manager
            .set_state(self.uuid, FirmwareUpdateState::Verifying);
        let deadline = tokio::time::Instant::now() + OTA_RECONNECT_TIMEOUT;
        loop {
            if let Ok(devices) = self.client.get_device_list().await
                && devices.iter().any(|device| {
                    device.uuid == self.uuid
                        && expected
                            .app
                            .is_none_or(|app| device.firmware_identity == *app)
                        && expected
                            .netcore
                            .is_none_or(|netcore| device.netcore_version == *netcore)
                        && expected
                            .bootloader
                            .is_none_or(|bootloader| device.bootloader_version == *bootloader)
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
    /// Detaches into the bootloader if needed, updates the bootloader when the release
    /// calls for it, writes the application to the inactive bank, and waits for the
    /// device to come back running it.
    async fn write_application(
        &self,
        downloads: &mut Downloads,
        requires_bootloader: &semver::Version,
        expected: FirmwareVersion,
        require_control: bool,
    ) -> eros::Result<()> {
        self.ensure_bootloader(
            downloads.bootloader.as_ref(),
            requires_bootloader,
            require_control,
        )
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
        self.mark_written(UpdateImage::Application);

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
                last_version = reported_application_version(
                    &self.manager.devices(),
                    self.uuid,
                    require_control,
                );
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

/// The reported firmware version and identity of `uuid`, if the hub lists it with a live control
/// connection or, unless `require_control` is set, with only its application's DFU runtime
/// descriptor.
fn reported_application_version(
    devices: &[Device],
    uuid: [u8; 6],
    require_control: bool,
) -> Option<([u32; 3], Option<FirmwareVersion>)> {
    devices
        .iter()
        .find(|device| {
            device.uuid == uuid
                && (device.control || (!require_control && device.dfu == DfuMode::Application))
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

    fn ats_lite(transport: Transport, dfu: DfuMode, control: bool, bootloader: &str) -> Device {
        Device {
            uuid: [1; 6],
            transport,
            control,
            dfu,
            auto_transport: false,
            availability: odyssey_hub_common::device::DeviceAvailability {
                firmware_update: Availability::Available,
                ..Default::default()
            },
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0, 1, 0],
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0x5211,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: bootloader.parse().unwrap_or_default(),
            gate: DeviceGate::None,
        }
    }

    fn entry_requiring(bootloader: semver::Version, with_stage2: bool) -> firmware::FirmwareEntry {
        let mut files = std::collections::HashMap::new();
        if with_stage2 {
            files.insert(
                "stage2-bootloader".to_string(),
                firmware::FileEntry {
                    sha256: "unused".into(),
                    size: 8,
                    version: Some(bootloader.clone()),
                },
            );
        }
        firmware::FirmwareEntry {
            version: "0.3.0".into(),
            requires_bootloader: bootloader,
            requires_netcore: semver::Version::new(0, 0, 0),
            min_desktop: "0.0.0".into(),
            files,
            released: None,
        }
    }

    #[test]
    fn ota_carries_a_wired_ats_lite_only_while_its_application_offers_nrf_dfu_above_the_floor() {
        let required = semver::Version::new(0, 0, 6);
        let plain = entry_requiring(required.clone(), false);
        let carrying = entry_requiring(required, true);
        let wired = |bootloader| ats_lite(Transport::Usb, DfuMode::None, true, bootloader);
        let mut without_nrf_dfu = wired("0.0.6");
        without_nrf_dfu.availability.firmware_update = Availability::Unknown;
        // Stage2 DFU and the runtime-only DFU interface never take OTA, and below
        // `RADIO_OTA_MIN_BOOTLOADER` only DFU can bring the bootloader up.
        for (device, entry, over_ota) in [
            (wired("0.0.6"), &plain, true),
            (wired("0.0.5"), &plain, false),
            (wired("0.0.5"), &carrying, true),
            (wired("0.0.2"), &carrying, false),
            (wired(""), &plain, false),
            (without_nrf_dfu, &plain, false),
            (
                ats_lite(Transport::Usb, DfuMode::Bootloader, false, "0.0.6"),
                &plain,
                false,
            ),
            (
                ats_lite(Transport::Usb, DfuMode::Application, false, "0.0.6"),
                &plain,
                false,
            ),
            (
                ats_lite(Transport::UsbMux, DfuMode::None, false, "0.0.6"),
                &plain,
                false,
            ),
        ] {
            assert_eq!(
                updates_over_ota(&device, "atslite1", entry),
                over_ota,
                "{:?} {:?} bootloader {:?}",
                device.transport,
                device.dfu,
                device.bootloader_version
            );
        }
        assert!(!updates_over_ota(
            &wired("0.0.6"),
            "marker-control-board",
            &plain
        ));
    }
}
