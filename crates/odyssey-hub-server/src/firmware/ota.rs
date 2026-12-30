//! Radio OTA session shared by every device that stages images over a link.
//!
//! [`send`] runs the whole update against an [`OtaTransport`]: check the
//! bootloader and net-core floors, stage the bootloader first when the release
//! needs a newer one than the unit runs, then stage the net core (when it has to
//! change) and the application, commit, and wait for the unit to come back
//! reporting the new versions. For application trials, verify the bank, send
//! `Confirm`, and wait for the recorded decision. Frame and status layouts are in
//! `odyssey_protocol::ota`; the device side is `better_ota`'s receiver.
//!
//! The session is identical for every device. Only the way a frame reaches the
//! unit differs, and that is what each [`OtaTransport`] supplies:
//!
//! - ATS Lite: `HubOtaTransport` in odyssey-desktop's
//!   `firmware_update/update_task.rs`. Frames go through the hub's
//!   `exchange_ota` RPC and out through `VmDevice::ota_exchange` over the device's
//!   link: USB for a plugged-in unit, BLE through a mux dongle otherwise.
//! - Marker control board: `MarkerOtaTransport` in `accessories/ota.rs`. Frames
//!   go to the marker's OTA GATT characteristic, either on the host's own
//!   Bluetooth adapter or relayed by an Odyssey dongle (`accessories/transport.rs`
//!   picks which).
//!
//! The dongle's own firmware never takes this path; it is updated over USB DFU.
//! The stage2 USB DFU path of an ATS Lite is recovery for a unit that no longer
//! runs its application.

use std::time::Duration;

use odyssey_firmware_manifest::{FileEntry, FirmwareEntry};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ota::{self, Code, Image, Request, Status};
use odyssey_usb::device::VmDevice;
use sha2::Digest as _;

use crate::firmware::firmware_semver;

/// Stage1 confirms the running stage2 once the booted application tells it to. Until the
/// application has confirmed its boot, the device answers [`Code::Starting`]. [`send`] asks again
/// every [`STAGE1_CONFIRM_POLL`] for at most [`STAGE1_CONFIRM_POLLS`] times; `Busy` is an error.
const STAGE1_CONFIRM_POLL: Duration = Duration::from_secs(2);
const STAGE1_CONFIRM_POLLS: usize = 30;
/// A relayed transfer carries at most this many OTA data bytes; the message framing takes the rest.
const PACKET_DATA_CHUNK: usize = odyssey_protocol::v1::MAX_OTA_DATA;
/// Data bytes a marker link carries at the default 23-byte ATT MTU.
const MARKER_DATA_CHUNK: usize = 12;
const DATA_HEADER: usize = odyssey_protocol::v1::MAX_OTA_FRAME - odyssey_protocol::v1::MAX_OTA_DATA;

/// Data bytes per [`Request::Data`] frame on a link whose largest frame is `max_frame` bytes.
const fn data_chunk(max_frame: usize) -> usize {
    // Rounded down to 4 bytes, which keeps the 12-byte chunk of a 20-byte frame.
    let chunk = max_frame.saturating_sub(DATA_HEADER) & !3;
    if chunk < MARKER_DATA_CHUNK {
        MARKER_DATA_CHUNK
    } else if chunk > PACKET_DATA_CHUNK {
        PACKET_DATA_CHUNK
    } else {
        chunk
    }
}

const _: () = {
    assert!(data_chunk(20) == MARKER_DATA_CHUNK);
    assert!(data_chunk(0) == MARKER_DATA_CHUNK);
    assert!(data_chunk(100) == 92);
    assert!(data_chunk(ota::MAX_FRAME) == PACKET_DATA_CHUNK);
};

#[derive(Debug, thiserror::Error)]
pub enum OtaError {
    #[error("the connection failed: {0}")]
    Transport(String),
    #[error("device does not support radio OTA; update over USB first")]
    Unsupported,
    #[error("the device reported {0}")]
    Device(Code),
    #[error("invalid OTA status: {0}")]
    Status(Code),
    #[error("manifest image {0} is missing")]
    MissingImage(&'static str),
    #[error("manifest image {0} was not validated")]
    InvalidImage(&'static str),
    #[error("target bootloader floor {floor} exceeds known compatible floor {known}")]
    BootloaderFloor { floor: String, known: String },
    #[error("device staged bitmap does not include {0:?}")]
    NotStaged(Image),
    #[error("device did not acknowledge expected OTA offset {expected}; got {actual}")]
    Offset { expected: u32, actual: u32 },
    #[error("device reported unsupported image {0:?}")]
    ImageUnsupported(Image),
    #[error("device did not return the expected firmware versions after reboot")]
    VersionMismatch,
    #[error(
        "the new firmware could not start the motion sensor; the unit keeps or returns to its previous firmware"
    )]
    SensorFailed,
}

/// Firmware identities a unit must report after reconnecting. `None` is not checked.
#[derive(Clone, Copy, Debug)]
pub struct Expected<'a> {
    pub app: Option<&'a FirmwareVersion>,
    pub netcore: Option<&'a FirmwareVersion>,
    pub bootloader: Option<&'a FirmwareVersion>,
}

/// Carries one OTA request frame to the device and returns its status reply.
///
/// The transport owns the link, including the reconnect after the commit
/// reboots the unit. It reports failures as text; [`send`] wraps them in
/// [`OtaError::Transport`].
pub trait OtaTransport {
    /// Sends the data phase and validates each receipt before the final staging query.
    fn send_data(
        &mut self,
        image: Image,
        bytes: &[u8],
        chunk_size: usize,
    ) -> impl Future<Output = Result<(), OtaError>>
    where
        Self: Sized,
    {
        async move {
            for (index, data) in bytes.chunks(chunk_size).enumerate() {
                let offset = index * chunk_size;
                let request = Request::Data {
                    offset: u32::try_from(offset)
                        .map_err(|_conversion_error| OtaError::InvalidImage("image"))?,
                    data,
                };
                let status = exchange(self, request).await?;
                check_receipt(status, image, offset + data.len(), bytes.len())?;
            }
            Ok(())
        }
    }
    fn exchange(
        &mut self,
        frame: &[u8],
    ) -> impl Future<Output = Result<[u8; ota::STATUS_LEN], String>>;
    /// Reconnects and reports whether the unit now runs exactly the identities in
    /// `expected`. The net core and the bootloader are read from the unit's `Hello`
    /// after the reconnect, never from OTA status.
    fn verify_reconnected(
        &mut self,
        expected: Expected<'_>,
    ) -> impl Future<Output = Result<bool, String>>;
    /// Largest request frame in bytes the link carries now. A marker link learns it during
    /// the first exchange, so [`send`] reads it after the `Begin` request.
    fn max_frame(&self) -> usize {
        ota::MAX_FRAME
    }
    /// Pause between attempts while the device answers `Starting` because its application has
    /// not confirmed its boot yet.
    fn confirmation_poll(&self) -> Duration {
        STAGE1_CONFIRM_POLL
    }
}

/// An image that [`send`] re-checks against its manifest size and SHA-256
/// before transferring a byte.
#[derive(Clone, Copy, Debug)]
pub struct VerifiedImage<'a> {
    pub bytes: &'a [u8],
    pub manifest: &'a FileEntry,
}

/// The images a release provides, plus what the host knows about the unit.
///
/// Which application field is used depends on the bank the device reports:
/// `application` for a single image, `app_a`/`app_b` for dual-bank units.
#[derive(Clone, Copy, Debug)]
pub struct Images<'a> {
    pub application: Option<VerifiedImage<'a>>,
    pub app_a: Option<VerifiedImage<'a>>,
    pub app_b: Option<VerifiedImage<'a>>,
    pub netcore: Option<VerifiedImage<'a>>,
    /// Full identity the unit must report after it reboots into the new application.
    pub app_version: FirmwareVersion,
    /// Net core identity the unit reported in its latest `Hello`, unknown when it
    /// reports none. A unit without a net core passes unknown and carries no net-core image.
    pub running_netcore: FirmwareVersion,
    /// Bootloader version the unit is known to run. A release whose
    /// `requires_bootloader` is above it needs the bootloader round, or is refused with
    /// [`OtaError::BootloaderFloor`] before any image is sent when it cannot run.
    /// ATS Lite reports it over the control channel (`Device::bootloader_version`); see
    /// `RADIO_OTA_MIN_BOOTLOADER` in odyssey-desktop's
    /// `firmware_update/update_manager.rs` for why. Every marker board has the same one,
    /// `MARKER_BOOTLOADER` in `firmware.rs`.
    pub known_bootloader_floor: &'a semver::Version,
    /// Stage2 bootloader image of the release. Its manifest `version` is what the unit
    /// must report after the bootloader round.
    pub bootloader: Option<VerifiedImage<'a>>,
    /// Application identity the unit reported in its latest `Hello`, unknown when it
    /// reports none. The bootloader round expects the unit to still run it afterwards.
    pub running_app: FirmwareVersion,
}

async fn request_status<T: OtaTransport>(
    transport: &mut T,
    request: Request<'_>,
) -> Result<Status, OtaError> {
    let mut frame = [0; ota::MAX_FRAME];
    let length = request.encode(&mut frame).map_err(OtaError::Status)?;
    let reply = transport
        .exchange(&frame[..length])
        .await
        .map_err(OtaError::Transport)?;
    Status::decode(&reply).map_err(OtaError::Status)
}

async fn exchange<T: OtaTransport>(
    transport: &mut T,
    request: Request<'_>,
) -> Result<Status, OtaError> {
    check_status(request_status(transport, request).await?)
}

pub(crate) fn check_status(status: Status) -> Result<Status, OtaError> {
    if status.error == Code::SensorFailed {
        return Err(OtaError::SensorFailed);
    }
    if status.error != Code::Ok {
        return Err(OtaError::Device(status.error));
    }
    Ok(status)
}

/// Waits for the application to confirm its boot after OTA or USB DFU.
///
/// # Errors
///
/// Returns the transport or status error, including `Starting` if the trial never settles.
pub async fn query_until_ready<T: OtaTransport>(transport: &mut T) -> Result<Status, OtaError> {
    check_status(wait_for_startup(transport).await?)
}

async fn wait_for_startup<T: OtaTransport>(transport: &mut T) -> Result<Status, OtaError> {
    for _ in 0..STAGE1_CONFIRM_POLLS {
        let status = request_status(transport, Request::Query).await?;
        if status.error != Code::Starting {
            return Ok(status);
        }
        tokio::time::sleep(transport.confirmation_poll()).await;
    }
    request_status(transport, Request::Query).await
}

fn ensure_image(image: VerifiedImage<'_>, name: &'static str) -> Result<(), OtaError> {
    if image.bytes.is_empty()
        || u64::try_from(image.bytes.len()).ok() != Some(image.manifest.size)
        || hex::encode(sha2::Sha256::digest(image.bytes)) != image.manifest.sha256
    {
        return Err(OtaError::InvalidImage(name));
    }
    Ok(())
}

/// Checks that the device has the first `end` bytes of an image with `size` bytes, and returns
/// how many that are.
pub(crate) fn check_receipt(
    status: Status,
    image: Image,
    end: usize,
    size: usize,
) -> Result<u32, OtaError> {
    let expected =
        u32::try_from(end).map_err(|_conversion_error| OtaError::InvalidImage("image"))?;
    let staged = end == size && status.receiving.is_none() && status.staged & image.bit() != 0;
    if !staged && (status.receiving != Some(image) || status.offset != expected) {
        return Err(OtaError::Offset {
            expected,
            actual: status.offset,
        });
    }
    Ok(expected)
}

/// Writes one data object of a tracker image over USB.
///
/// Tracker firmware that does not offer nRF DFU data objects updates through USB DFU
/// recovery instead. `total` is the image size from `Begin`.
pub(crate) async fn write_ota_object(
    device: &VmDevice,
    total: usize,
    offset: u32,
    bytes: &[u8],
    crc: u32,
) -> Result<(), String> {
    let start = usize::try_from(offset).map_err(|_overflow| "OTA offset exceeds bounds")?;
    let end = start + bytes.len();
    if bytes.is_empty()
        || bytes.len() > ota::nrf_dfu::OBJECT_SIZE
        || start % ota::nrf_dfu::OBJECT_SIZE != 0
        || end > total
        || u32::try_from(total).is_err()
        || (end < total && bytes.len() != ota::nrf_dfu::OBJECT_SIZE)
    {
        return Err("invalid OTA object size or offset".into());
    }
    if !device
        .supports_nrf_dfu()
        .await
        .map_err(|error| error.to_string())?
    {
        return Err("This tracker's firmware updates only in update mode over USB".into());
    }
    device
        .write_nrf_dfu_object(offset, bytes, crc)
        .await
        .map_err(|error| error.to_string())
}

async fn transfer<T: OtaTransport>(
    transport: &mut T,
    image: Image,
    bytes: &[u8],
) -> Result<(), OtaError> {
    let size =
        u32::try_from(bytes.len()).map_err(|_conversion_error| OtaError::InvalidImage("image"))?;
    let status = exchange(
        transport,
        Request::Begin {
            image,
            size,
            crc32: ota::crc32(bytes),
        },
    )
    .await?;
    if status.receiving != Some(image) || status.offset != 0 {
        return Err(OtaError::Offset {
            expected: 0,
            actual: status.offset,
        });
    }

    let chunk_size = data_chunk(transport.max_frame());
    transport.send_data(image, bytes, chunk_size).await?;

    let status = exchange(transport, Request::Query).await?;
    if status.staged & image.bit() == 0 {
        return Err(OtaError::NotStaged(image));
    }
    Ok(())
}
async fn transfer_safely<T: OtaTransport>(
    transport: &mut T,
    image: Image,
    bytes: &[u8],
) -> Result<(), OtaError> {
    match transfer(transport, image, bytes).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = exchange(transport, Request::Abort).await;
            Err(error)
        }
    }
}

/// Sends verified images through an acknowledged accessory or packet transport.
///
/// A release whose `requires_bootloader` is above the bootloader the unit runs
/// takes two rounds. The first stages only the bootloader, commits, and waits
/// for the unit to come back reporting the new bootloader and still the old
/// application. The second stages the application and, when the release carries
/// a newer one than the unit runs, the net core, then commits and waits for the
/// new versions. Within a round every image is staged before the single commit,
/// and any failure before it aborts the staged data, so the running firmware is
/// untouched.
///
/// # Errors
///
/// Returns an [`OtaError`] when the transport fails, the device rejects or does not
/// support the update, an image is missing or fails validation, a transfer is not
/// acknowledged at the expected offset, or the device does not report the new versions
/// after reboot. A release that needs a newer bootloader than the unit runs is refused
/// with [`OtaError::BootloaderFloor`] unless the device can take a bootloader and the
/// release carries one that meets the requirement. A failed transfer is aborted on the
/// device before the error returns.
pub async fn send<T: OtaTransport>(
    transport: &mut T,
    entry: &FirmwareEntry,
    images: Images<'_>,
) -> Result<(), OtaError> {
    let installed_bootloader = if entry.requires_bootloader > *images.known_bootloader_floor {
        Some(update_bootloader(transport, entry, &images).await?)
    } else {
        None
    };
    update_application(transport, entry, &images, installed_bootloader).await
}

/// First round: stages the release's bootloader alone and returns the version the unit
/// reports once it has been swapped in.
async fn update_bootloader<T: OtaTransport>(
    transport: &mut T,
    entry: &FirmwareEntry,
    images: &Images<'_>,
) -> Result<FirmwareVersion, OtaError> {
    let floor = || OtaError::BootloaderFloor {
        floor: entry.requires_bootloader.to_string(),
        known: images.known_bootloader_floor.to_string(),
    };
    let bootloader = images.bootloader.ok_or_else(floor)?;
    let target = bootloader
        .manifest
        .version
        .as_ref()
        .filter(|target| target.cmp_precedence(&entry.requires_bootloader).is_ge())
        .ok_or_else(floor)?;
    ensure_image(bootloader, "bootloader")?;
    let expected_bootloader = target
        .to_string()
        .parse::<FirmwareVersion>()
        .map_err(|_unreadable| OtaError::InvalidImage("bootloader"))?;

    let status = query_until_ready(transport).await?;
    if status.supported & Image::Bootloader.bit() == 0 {
        return Err(floor());
    }
    stage_and_commit(
        transport,
        &status,
        &[(Image::Bootloader, bootloader.bytes)],
        Expected {
            app: images.running_app.known().as_ref(),
            netcore: None,
            bootloader: Some(&expected_bootloader),
        },
    )
    .await?;
    Ok(expected_bootloader)
}

/// Last round: stages the application and, when the release carries a newer one, the net core.
async fn update_application<T: OtaTransport>(
    transport: &mut T,
    entry: &FirmwareEntry,
    images: &Images<'_>,
    installed_bootloader: Option<FirmwareVersion>,
) -> Result<(), OtaError> {
    let status = query_until_ready(transport).await?;
    if status.supported == 0 {
        return Err(OtaError::Unsupported);
    }
    let (slot_name, application) = match status.app_slot {
        0 => ("app", images.application),
        1 => ("app-a", images.app_a),
        2 => ("app-b", images.app_b),
        _ => return Err(OtaError::Status(Code::State)),
    };
    let app_image = Image::Application;
    let application = application.ok_or(OtaError::MissingImage(slot_name))?;
    ensure_image(application, "application")?;
    if status.supported & app_image.bit() == 0 {
        return Err(OtaError::ImageUnsupported(app_image));
    }

    if let Some(netcore) = images.netcore {
        ensure_image(netcore, "net-core")?;
    }
    // Unlike `plan_update_steps` (DFU), a net core this release carries counts
    // toward `requires_netcore` here; the reconnect check reads it back.
    let running_netcore =
        firmware_semver(images.running_netcore).unwrap_or_else(|| semver::Version::new(0, 0, 0));
    let published_netcore = images
        .netcore
        .and_then(|image| image.manifest.version.as_ref());
    let netcore_floor = &entry.requires_netcore;
    let has_floor = *netcore_floor != semver::Version::new(0, 0, 0);
    if has_floor
        && running_netcore.cmp_precedence(netcore_floor).is_lt()
        && published_netcore.is_none_or(|published| published.cmp_precedence(netcore_floor).is_lt())
    {
        return Err(OtaError::MissingImage("net-core meeting required floor"));
    }
    let netcore_target = published_netcore.unwrap_or(&running_netcore);
    let needs_netcore = netcore_target.cmp_precedence(&running_netcore).is_gt()
        && (!has_floor || netcore_target.cmp_precedence(netcore_floor).is_ge());
    let expected_netcore = if needs_netcore {
        Some(
            netcore_target
                .to_string()
                .parse::<FirmwareVersion>()
                .map_err(|_unreadable| OtaError::InvalidImage("net-core"))?,
        )
    } else {
        images.running_netcore.known()
    };
    let mut transfers = Vec::with_capacity(2);
    if needs_netcore {
        if status.supported & Image::NetCore.bit() == 0 {
            return Err(OtaError::ImageUnsupported(Image::NetCore));
        }
        let netcore = images.netcore.ok_or(OtaError::MissingImage("net-core"))?;
        transfers.push((Image::NetCore, netcore.bytes));
    }
    // A net-core round that follows a USB recovery finds the target application running.
    if !(needs_netcore && images.running_app.known() == Some(images.app_version)) {
        transfers.push((app_image, application.bytes));
    }
    stage_and_commit(
        transport,
        &status,
        &transfers,
        Expected {
            app: Some(&images.app_version),
            netcore: expected_netcore.as_ref(),
            bootloader: installed_bootloader.as_ref(),
        },
    )
    .await
}

/// Tells an application on trial that it works, so that it stays after the next reset.
///
/// # Errors
///
/// Returns the transport or status error, or `VersionMismatch` if another slot runs or nothing
/// waits for a confirmation.
pub(crate) async fn confirm_application<T: OtaTransport>(
    transport: &mut T,
    previous_slot: u8,
) -> Result<(), OtaError> {
    let trial = wait_for_startup(transport).await?;
    if trial.error != Code::AwaitingConfirmation {
        check_status(trial)?;
        return Err(OtaError::VersionMismatch);
    }
    let expected_slot = match previous_slot {
        0 => 0,
        1 | 2 => 3 - previous_slot,
        _ => return Err(OtaError::Status(Code::State)),
    };
    if trial.app_slot != expected_slot {
        return Err(OtaError::VersionMismatch);
    }
    match exchange(transport, Request::Confirm).await {
        Ok(_) | Err(OtaError::Device(Code::Starting)) => {}
        Err(error) => return Err(error),
    }
    let confirmed = query_until_ready(transport).await?;
    if confirmed.app_slot != expected_slot {
        return Err(OtaError::VersionMismatch);
    }
    Ok(())
}

/// Stages `transfers` in order, commits once, and waits for the unit to report `expected`.
async fn stage_and_commit<T: OtaTransport>(
    transport: &mut T,
    status: &Status,
    transfers: &[(Image, &[u8])],
    expected: Expected<'_>,
) -> Result<(), OtaError> {
    // The device keeps its session across BLE drops; a stale one answers Begin with Busy.
    if status.receiving.is_some() || status.staged != 0 {
        exchange(transport, Request::Abort).await?;
    }
    for &(image, bytes) in transfers {
        let mut polls = 0;
        loop {
            match transfer_safely(transport, image, bytes).await {
                Err(OtaError::Device(Code::Starting))
                    if image != Image::Application && polls < STAGE1_CONFIRM_POLLS =>
                {
                    polls += 1;
                    tokio::time::sleep(transport.confirmation_poll()).await;
                }
                result => {
                    result?;
                    break;
                }
            }
        }
    }
    let staged = match exchange(transport, Request::Query).await {
        Ok(status) => status.staged,
        Err(error) => {
            let _ = exchange(transport, Request::Abort).await;
            return Err(error);
        }
    };
    if let Some((missing, _)) = transfers
        .iter()
        .find(|(image, _)| staged & image.bit() == 0)
    {
        let _ = exchange(transport, Request::Abort).await;
        return Err(OtaError::NotStaged(*missing));
    }

    // The commit reboots the unit, so its acknowledgement can be lost with the
    // link. The versions seen after reconnecting are the authority.
    let committed = exchange(transport, Request::Commit).await;
    // A unit that answers the commit with an error did not commit and will not reboot.
    if let Err(error @ OtaError::Device(_)) = committed {
        return Err(error);
    }
    let verified = transport
        .verify_reconnected(expected)
        .await
        .map_err(OtaError::Transport)?;
    if !verified {
        // A unit that failed to start its sensor answers until its rollback reset; a unit that
        // already rolled back answers normally and the versions stay the verdict.
        if let Err(error @ OtaError::SensorFailed) = exchange(transport, Request::Query).await {
            return Err(error);
        }
        return Err(OtaError::VersionMismatch);
    }
    let result = if staged & Image::Application.bit() != 0 {
        confirm_application(transport, status.app_slot).await
    } else {
        query_until_ready(transport).await.map(|_| ())
    };
    match result {
        Ok(()) => {}
        Err(OtaError::Transport(_)) => return Err(OtaError::VersionMismatch),
        Err(error) => return Err(error),
    }
    if let Err(error) = committed {
        tracing::debug!(?error, "OTA commit acknowledgement lost during reconnect");
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod hardware_tests;

#[cfg(test)]
mod tests;
