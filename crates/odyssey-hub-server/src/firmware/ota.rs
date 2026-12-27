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
//!   link: USB for a plugged-in unit, BLE through a mux dongle otherwise. Chunking is
//!   [`LinkMtu::Packet`].
//! - Marker control board: `MarkerOtaTransport` in `accessories/ota.rs`. Frames
//!   go to the marker's OTA GATT characteristic, either on the host's own
//!   Bluetooth adapter or relayed by an Odyssey dongle (`accessories/transport.rs`
//!   picks which). Chunking is [`LinkMtu::Marker`].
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

/// Data bytes per [`Request::Data`] frame on a tracker control link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMtu {
    /// `OtaRequest` messages over the unit's link.
    Packet,
    /// One GATT write per frame, sized by [`OtaTransport::max_frame`].
    Marker,
}

impl LinkMtu {
    const fn data_chunk(self, max_frame: usize) -> usize {
        match self {
            Self::Packet => PACKET_DATA_CHUNK,
            Self::Marker => {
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
        }
    }
}

const _: () = {
    assert!(LinkMtu::Marker.data_chunk(20) == MARKER_DATA_CHUNK);
    assert!(LinkMtu::Marker.data_chunk(0) == MARKER_DATA_CHUNK);
    assert!(LinkMtu::Marker.data_chunk(100) == 92);
    assert!(LinkMtu::Marker.data_chunk(ota::MAX_FRAME) == PACKET_DATA_CHUNK);
};

#[derive(Debug, thiserror::Error)]
pub enum OtaError {
    #[error("OTA transport failed: {0}; recover this unit over USB")]
    Transport(String),
    #[error("device does not support radio OTA; update over USB first")]
    Unsupported,
    #[error("device reported {0}; recover this unit over USB")]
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
    pub device_type: &'a str,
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
    /// `firmware_update/update_manager.rs` for why. Marker physical-provisioning
    /// generations define their compatible floor in `accessories/ota.rs`.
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

pub(crate) fn check_receipt(
    status: Status,
    image: Image,
    end: usize,
    size: usize,
) -> Result<(), OtaError> {
    let expected =
        u32::try_from(end).map_err(|_conversion_error| OtaError::InvalidImage("image"))?;
    let staged = end == size && status.receiving.is_none() && status.staged & image.bit() != 0;
    if !staged && (status.receiving != Some(image) || status.offset != expected) {
        return Err(OtaError::Offset {
            expected,
            actual: status.offset,
        });
    }
    Ok(())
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
    link: LinkMtu,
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

    let chunk_size = link.data_chunk(transport.max_frame());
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
    link: LinkMtu,
) -> Result<(), OtaError> {
    match transfer(transport, image, bytes, link).await {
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
    link: LinkMtu,
    entry: &FirmwareEntry,
    images: Images<'_>,
) -> Result<(), OtaError> {
    let installed_bootloader = if entry.requires_bootloader > *images.known_bootloader_floor {
        Some(update_bootloader(transport, link, entry, &images).await?)
    } else {
        None
    };
    update_application(transport, link, entry, &images, installed_bootloader).await
}

/// First round: stages the release's bootloader alone and returns the version the unit
/// reports once it has been swapped in.
async fn update_bootloader<T: OtaTransport>(
    transport: &mut T,
    link: LinkMtu,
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
        link,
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
    link: LinkMtu,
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
        link,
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
    link: LinkMtu,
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
            match transfer_safely(transport, image, bytes, link).await {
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
mod tests {
    use better_ota::{Action, Receiver, Slots, Staged};
    use firmware_image::Component;
    use odyssey_firmware_manifest::{FileEntry, FirmwareEntry};
    use odyssey_protocol::ota::{self, Code, Image, Request};
    use sha2::Digest as _;

    use super::{
        Expected, FirmwareVersion, Images, LinkMtu, OtaError, OtaTransport, VerifiedImage,
        confirm_application, exchange, send, transfer,
    };

    const APP: &[u8] = b"test-appOTA5";

    #[test]
    fn marker_receipts_cannot_skip_chunks_or_stage_early() {
        let app = Image::Application;
        let mut receipt = ota::Status {
            error: Code::Ok,
            app_slot: 0,
            supported: app.bit(),
            staged: 0,
            receiving: Some(app),
            offset: 440,
        };
        assert!(super::check_receipt(receipt, app, 220, 444).is_err());
        super::check_receipt(receipt, app, 440, 444).unwrap();
        receipt.receiving = None;
        receipt.offset = 0;
        receipt.staged = app.bit();
        assert!(super::check_receipt(receipt, app, 440, 444).is_err());
        super::check_receipt(receipt, app, 444, 444).unwrap();
    }

    struct Flash {
        app: Vec<u8>,
        netcore: Vec<u8>,
        bootloader: Vec<u8>,
        committed: Vec<Staged>,
        headers: Vec<(Image, [u8; firmware_image::DFU_HEADER_LEN])>,
        headers_at_commit: usize,
    }

    impl Flash {
        fn new() -> Self {
            Self {
                app: vec![0xff; 256],
                netcore: vec![0xff; 256],
                bootloader: vec![0xff; 256],
                committed: Vec::new(),
                headers: Vec::new(),
                headers_at_commit: 0,
            }
        }
    }

    impl Slots for Flash {
        fn capacity(&self, _image: Image) -> u32 {
            256
        }

        fn write(
            &mut self,
            image: Image,
            offset: u32,
            data: &[u8],
        ) -> impl Future<Output = Result<(), Code>> {
            let memory = match image {
                Image::Application => &mut self.app,
                Image::NetCore => &mut self.netcore,
                Image::Bootloader => &mut self.bootloader,
            };
            std::future::ready(range(memory.len(), offset, data.len()).map(|range| {
                memory[range].copy_from_slice(data);
            }))
        }

        fn read(
            &mut self,
            image: Image,
            offset: u32,
            data: &mut [u8],
        ) -> impl Future<Output = Result<(), Code>> {
            let memory = match image {
                Image::Application => &self.app,
                Image::NetCore => &self.netcore,
                Image::Bootloader => &self.bootloader,
            };
            std::future::ready(range(memory.len(), offset, data.len()).map(|range| {
                data.copy_from_slice(&memory[range]);
            }))
        }

        fn component(&self, image: Image) -> Component {
            match image {
                Image::Application => Component::Lite1App,
                Image::NetCore => Component::Lite1NetCore,
                Image::Bootloader => Component::Lite1Bootloader,
            }
        }

        fn write_header(
            &mut self,
            image: Image,
            header: &[u8; firmware_image::DFU_HEADER_LEN],
        ) -> impl Future<Output = Result<(), Code>> {
            self.headers.push((image, *header));
            std::future::ready(Ok(()))
        }

        fn valid(&mut self, _image: Image, _size: u32) -> impl Future<Output = Result<(), Code>> {
            std::future::ready(Ok(()))
        }

        fn commit(&mut self, staged: Staged) -> impl Future<Output = Result<(), Code>> {
            self.headers_at_commit = self.headers.len();
            self.committed.push(staged);
            std::future::ready(Ok(()))
        }
    }

    fn range(memory_len: usize, offset: u32, len: usize) -> Result<std::ops::Range<usize>, Code> {
        let start = usize::try_from(offset).map_err(|_conversion_error| Code::Size)?;
        let end = start.checked_add(len).ok_or(Code::Size)?;
        if end > memory_len {
            return Err(Code::Size);
        }
        Ok(start..end)
    }

    struct Device {
        receiver: Receiver,
        flash: Flash,
        slot: u8,
        /// Image bits the device reports as receivable.
        supported: u8,
        current_netcore: FirmwareVersion,
        /// Identity the unit reports after an application commit.
        app_version: FirmwareVersion,
        running_app: FirmwareVersion,
        target_netcore: FirmwareVersion,
        bootloader: FirmwareVersion,
        /// Bootloader the unit reports after a bootloader commit.
        target_bootloader: FirmwareVersion,
        corrupt_next_data: bool,
        reset: bool,
        protocol_version: u8,
        refuse_commit: Option<Code>,
        /// `Begin` requests for the net core or the bootloader still to answer with `Starting`.
        busy_begins: usize,
        /// After a commit the unit answers every frame `SensorFailed`.
        sensor_failed: bool,
        trial: bool,
    }

    impl Device {
        fn new(corrupt_next_data: bool) -> Self {
            Self {
                receiver: Receiver::new(),
                flash: Flash::new(),
                slot: 2,
                supported: Image::Application.bit()
                    | Image::NetCore.bit()
                    | Image::Bootloader.bit(),
                current_netcore: netcore_of("0.0.3"),
                app_version: version(),
                running_app: old_version(),
                target_netcore: netcore_of("0.1.0"),
                bootloader: netcore_of("0.0.5"),
                target_bootloader: netcore_of("0.0.6"),
                corrupt_next_data,
                reset: false,
                protocol_version: odyssey_protocol::OTA_PROTOCOL_REVISION,
                refuse_commit: None,
                busy_begins: 0,
                sensor_failed: false,
                trial: false,
            }
        }
    }

    #[tokio::test]
    async fn wrong_bank_does_not_receive_approval() {
        let mut device = Device::new(false);
        device.trial = true;
        let previous = device.slot;
        assert!(matches!(
            confirm_application(&mut device, previous).await,
            Err(OtaError::VersionMismatch)
        ));
        assert!(device.trial);
    }

    /// A marker board has one slot, so the new firmware runs where the old one did.
    #[tokio::test]
    async fn a_board_with_one_slot_is_confirmed_by_a_later_session() {
        let mut device = Device::new(false);
        device.slot = 0;
        device.trial = true;
        confirm_application(&mut device, 0)
            .await
            .expect("confirmed");
        assert!(!device.trial);
    }

    impl OtaTransport for Device {
        async fn exchange(&mut self, frame: &[u8]) -> Result<[u8; ota::STATUS_LEN], String> {
            if self.reset && self.sensor_failed {
                let mut status = self.receiver.status(self.slot, self.supported);
                status.error = Code::SensorFailed;
                return Ok(status.encode());
            }
            if self.trial {
                let mut status = self.receiver.status(self.slot, self.supported);
                status.error = if Request::decode(frame) == Ok(Request::Confirm) {
                    self.trial = false;
                    Code::Starting
                } else {
                    Code::AwaitingConfirmation
                };
                return Ok(status.encode());
            }
            let mut frame = frame.to_vec();
            if self.corrupt_next_data && frame.first() == Some(&2) && frame.len() > 5 {
                frame[5] ^= 1;
                self.corrupt_next_data = false;
            }
            if self.busy_begins > 0
                && matches!(
                    Request::decode(&frame),
                    Ok(Request::Begin { image, .. }) if image != Image::Application
                )
            {
                self.busy_begins -= 1;
                let mut status = self.receiver.status(self.slot, self.supported);
                status.error = Code::Starting;
                return Ok(status.encode());
            }
            if let (Some(code), Ok(Request::Commit)) = (self.refuse_commit, Request::decode(&frame))
            {
                let mut status = self.receiver.status(self.slot, self.supported);
                status.error = code;
                return Ok(status.encode());
            }
            match self.receiver.handle(&mut self.flash, &frame).await {
                Ok(Action::Reset) => {
                    self.reset = true;
                    let committed = self.flash.committed.last().copied().unwrap_or_default();
                    if committed.app.is_some() {
                        self.running_app = self.app_version;
                        self.trial = true;
                        if self.slot != 0 {
                            self.slot = 3 - self.slot;
                        }
                    }
                    if committed.bootloader.is_some() {
                        self.bootloader = self.target_bootloader;
                    }
                }
                Ok(Action::Continue) | Err(_) => {}
            }
            let status = self.receiver.status(self.slot, self.supported);
            let mut bytes = status.encode();
            bytes[0] = self.protocol_version;
            Ok(bytes)
        }

        fn confirmation_poll(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }

        fn verify_reconnected(
            &mut self,
            expected: Expected<'_>,
        ) -> impl Future<Output = Result<bool, String>> {
            std::future::ready(Ok(self.reset
                && expected.app.is_none_or(|app| *app == self.running_app)
                && expected
                    .netcore
                    .is_none_or(|netcore| *netcore == self.target_netcore)
                && expected
                    .bootloader
                    .is_none_or(|bootloader| *bootloader == self.bootloader)))
        }
    }

    fn version() -> FirmwareVersion {
        "1.2.3-nightly.20261210.t103752.gf6829a8826cc"
            .parse()
            .expect("valid identity")
    }

    fn old_version() -> FirmwareVersion {
        "1.2.2".parse().expect("valid identity")
    }

    fn netcore_of(text: &str) -> FirmwareVersion {
        text.parse().expect("valid net core identity")
    }

    fn file(bytes: &[u8], version: Option<&str>) -> FileEntry {
        FileEntry {
            sha256: hex::encode(sha2::Sha256::digest(bytes)),
            size: bytes.len() as u64,
            version: version.map(|version| version.parse().expect("valid semver")),
        }
    }

    fn entry() -> FirmwareEntry {
        FirmwareEntry {
            version: "1.2.3".into(),
            requires_bootloader: semver::Version::new(0, 0, 0),
            requires_netcore: semver::Version::new(0, 0, 1),
            min_desktop: "0.0.0".into(),
            files: std::collections::HashMap::default(),
            released: None,
        }
    }

    #[tokio::test]
    async fn status_with_another_protocol_version_is_refused_before_any_image_write() {
        let app = b"unsigned application";
        let app_file = file(app, None);
        let current = odyssey_protocol::OTA_PROTOCOL_REVISION;
        for version in [0, current - 1, current + 1] {
            let mut device = Device::new(false);
            device.protocol_version = version;
            let result = update(&mut device, LinkMtu::Packet, (app, &app_file), None).await;
            assert!(
                matches!(result, Err(OtaError::Status(Code::InvalidFrame))),
                "version {version}: {result:?}"
            );
            assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
            assert_eq!(device.flash.committed.len(), 0);
            assert_eq!(device.flash.headers.len(), 0);
        }
    }
    #[tokio::test]
    async fn stages_target_bank_and_netcore_before_one_commit() {
        let app_a = b"wrong bank application image";
        let app_b = APP;
        let netcore = b"new network core image";
        let app_a_file = file(app_a, None);
        let app_b_file = file(app_b, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        let mut device = Device::new(false);

        send(
            &mut device,
            LinkMtu::Marker,
            &entry(),
            Images {
                device_type: "atslite1",
                application: None,
                app_a: Some(VerifiedImage {
                    bytes: app_a,
                    manifest: &app_a_file,
                }),
                app_b: Some(VerifiedImage {
                    bytes: app_b,
                    manifest: &app_b_file,
                }),
                netcore: Some(VerifiedImage {
                    bytes: netcore,
                    manifest: &netcore_file,
                }),
                app_version: version(),
                running_netcore: netcore_of("0.0.3"),
                known_bootloader_floor: &semver::Version::new(0, 0, 0),
                bootloader: None,
                running_app: FirmwareVersion::default(),
            },
        )
        .await
        .expect("complete radio update");

        assert_eq!(device.flash.committed.len(), 1);
        assert!(device.reset);
        assert!(!device.trial);
        assert_eq!(&device.flash.app[..app_b.len()], app_b);
        assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
    }

    #[tokio::test]
    async fn checksum_failure_never_commits_and_can_recover_over_usb() {
        let app = APP;
        let app_file = file(app, None);
        let mut device = Device::new(true);

        let result = send(
            &mut device,
            LinkMtu::Packet,
            &entry(),
            Images {
                device_type: "atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app,
                    manifest: &app_file,
                }),
                netcore: None,
                app_version: version(),
                running_netcore: netcore_of("0.0.3"),
                known_bootloader_floor: &semver::Version::new(0, 0, 0),
                bootloader: None,
                running_app: FirmwareVersion::default(),
            },
        )
        .await;

        let error = result.expect_err("corrupted checksum must stop before commit");
        assert!(
            matches!(&error, OtaError::Device(Code::Checksum)),
            "unexpected OTA failure: {error:?}"
        );
        assert!(error.to_string().contains("USB"));
        assert_eq!(device.flash.committed.len(), 0);
        assert!(!device.reset);
        let status = device.receiver.status(device.slot, device.supported);
        assert_eq!(status.receiving, None);
        assert_eq!(status.staged, 0);
    }

    #[tokio::test]
    async fn interrupted_receiving_session_is_aborted_before_retry() {
        let stale = b"interrupted application image";
        let app = APP;
        let app_file = file(app, None);
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;
        let begin = Request::Begin {
            image: Image::Application,
            size: u32::try_from(stale.len()).expect("size"),
            crc32: ota::crc32(stale),
        };
        exchange(&mut device, begin).await.expect("stale begin");
        assert_eq!(
            device.receiver.status(2, 0).receiving,
            Some(Image::Application)
        );

        update(&mut device, LinkMtu::Packet, (app, &app_file), None)
            .await
            .expect("retry after interrupted transfer");

        assert_eq!(device.flash.committed.len(), 1);
        assert_eq!(&device.flash.app[..app.len()], app);
    }

    #[tokio::test]
    async fn staged_session_is_aborted_before_retry() {
        let stale = b"oldstageOTA5";
        let app = APP;
        let app_file = file(app, None);
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;
        transfer(&mut device, Image::Application, stale, LinkMtu::Packet)
            .await
            .expect("stage stale image");
        assert_ne!(device.receiver.status(2, 0).staged, 0);

        update(&mut device, LinkMtu::Packet, (app, &app_file), None)
            .await
            .expect("retry after staged session");

        assert_eq!(device.flash.committed.len(), 1);
        assert_eq!(&device.flash.app[..app.len()], app);
    }

    async fn update(
        device: &mut Device,
        link: LinkMtu,
        app: (&[u8], &FileEntry),
        netcore: Option<(&[u8], &FileEntry)>,
    ) -> Result<(), OtaError> {
        let bootloader = match link {
            LinkMtu::Packet => semver::Version::new(1, 0, 0),
            LinkMtu::Marker => semver::Version::new(0, 0, 0),
        };
        let running_netcore = device.current_netcore;
        send(
            device,
            link,
            &entry(),
            Images {
                device_type: "atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app.0,
                    manifest: app.1,
                }),
                netcore: netcore.map(|(bytes, manifest)| VerifiedImage { bytes, manifest }),
                app_version: version(),
                running_netcore,
                known_bootloader_floor: &bootloader,
                bootloader: None,
                running_app: FirmwareVersion::default(),
            },
        )
        .await
    }

    async fn update_with(
        device: &mut Device,
        target: &FirmwareEntry,
        app: (&[u8], &FileEntry),
        netcore: Option<(&[u8], &FileEntry)>,
    ) -> Result<(), OtaError> {
        let running_netcore = device.current_netcore;
        send(
            device,
            LinkMtu::Packet,
            target,
            Images {
                device_type: "atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app.0,
                    manifest: app.1,
                }),
                netcore: netcore.map(|(bytes, manifest)| VerifiedImage { bytes, manifest }),
                app_version: version(),
                running_netcore,
                known_bootloader_floor: &semver::Version::new(1, 0, 0),
                bootloader: None,
                running_app: FirmwareVersion::default(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn device_builds_headers_from_component_size_and_sha256_before_commit() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        let mut device = Device::new(false);

        update(
            &mut device,
            LinkMtu::Packet,
            (app, &app_file),
            Some((netcore, &netcore_file)),
        )
        .await
        .expect("update");

        let header = |component, bytes: &[u8]| {
            firmware_image::dfu_header(
                component,
                u32::try_from(bytes.len()).expect("size"),
                &sha2::Sha256::digest(bytes).into(),
            )
        };
        assert_eq!(
            device.flash.headers,
            [
                (Image::Application, header(Component::Lite1App, app)),
                (Image::NetCore, header(Component::Lite1NetCore, netcore)),
            ]
        );
        assert_eq!(device.flash.headers_at_commit, 2);
        assert_eq!(device.flash.committed.len(), 1);
    }

    #[tokio::test]
    async fn legacy_ats_lite_updates_over_ota_on_the_header_format_stage2() {
        let app = APP;
        let app_file = file(app, None);
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;
        let mut target = entry();
        target.requires_bootloader = semver::Version::new(0, 0, 6);
        send(
            &mut device,
            LinkMtu::Packet,
            &target,
            Images {
                device_type: "legacy-atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app,
                    manifest: &app_file,
                }),
                netcore: None,
                app_version: version(),
                running_netcore: netcore_of("0.0.3"),
                known_bootloader_floor: &semver::Version::new(0, 0, 6),
                bootloader: None,
                running_app: FirmwareVersion::default(),
            },
        )
        .await
        .expect("legacy ATS Lite has no factory-update boundary");
        assert_eq!(device.flash.committed.len(), 1);
        assert_eq!(&device.flash.app[..app.len()], app);
    }

    #[tokio::test]
    async fn netcore_update_is_confirmed_only_by_the_exact_manifest_identity() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        for (reported, confirmed) in [
            ("0.1.0", true),
            ("0.0.3", false),
            ("0.1.1", false),
            ("0.1.0-dev", false),
        ] {
            let mut device = Device::new(false);
            assert_eq!(device.current_netcore, netcore_of("0.0.3"));
            device.target_netcore = netcore_of(reported);

            let result = update(
                &mut device,
                LinkMtu::Packet,
                (app, &app_file),
                Some((netcore, &netcore_file)),
            )
            .await;

            assert_eq!(
                result.is_ok(),
                confirmed,
                "reconnect reporting {reported}: {result:?}"
            );
            assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
            if !confirmed {
                assert!(matches!(result, Err(OtaError::VersionMismatch)));
                assert!(device.trial);
            }
        }
    }

    #[tokio::test]
    async fn netcore_at_or_above_the_manifest_is_not_sent_again() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        for running in ["0.1.0", "0.2.0"] {
            let mut device = Device::new(false);
            device.current_netcore = netcore_of(running);
            device.target_netcore = netcore_of(running);

            update(
                &mut device,
                LinkMtu::Packet,
                (app, &app_file),
                Some((netcore, &netcore_file)),
            )
            .await
            .expect("application-only update");

            assert!(
                device.flash.netcore.iter().all(|byte| *byte == 0xff),
                "{running}"
            );
            assert_eq!(&device.flash.app[..app.len()], app);
        }
    }

    #[tokio::test]
    async fn netcore_floor_is_judged_on_the_reported_identity() {
        let app = APP;
        let app_file = file(app, None);
        let mut target = entry();
        target.requires_netcore = semver::Version::new(0, 1, 0);
        for (running, allowed) in [("0.0.3", false), ("0.1.0-dev", false), ("0.1.0", true)] {
            let mut device = Device::new(false);
            device.current_netcore = netcore_of(running);
            device.target_netcore = netcore_of(running);
            let result = update_with(&mut device, &target, (app, &app_file), None).await;
            assert_eq!(result.is_ok(), allowed, "{running}: {result:?}");
        }
        // 0.0.0 is no floor, even for a net core that reports nothing.
        let mut device = Device::new(false);
        device.current_netcore = FirmwareVersion::default();
        device.target_netcore = FirmwareVersion::default();
        let mut open = entry();
        open.requires_netcore = semver::Version::new(0, 0, 0);
        update_with(&mut device, &open, (app, &app_file), None)
            .await
            .expect("no floor");
    }

    #[tokio::test]
    async fn commit_refusal_reports_reason_without_waiting_for_reboot() {
        let app = APP;
        let app_file = file(app, None);
        for refusal in [Code::Checksum, Code::Flash] {
            let mut device = Device::new(false);
            device.target_netcore = device.current_netcore;
            device.refuse_commit = Some(refusal);

            let result = update(&mut device, LinkMtu::Packet, (app, &app_file), None).await;

            assert!(
                matches!(&result, Err(OtaError::Device(code)) if *code == refusal),
                "unexpected OTA result for {refusal:?}: {result:?}"
            );
            assert_eq!(device.flash.committed.len(), 0);
            assert!(!device.reset);
        }
    }

    fn bootloader_release() -> FirmwareEntry {
        let mut target = entry();
        target.requires_bootloader = semver::Version::new(0, 0, 6);
        target
    }

    /// Sends `app` to a unit that runs bootloader 0.0.5 against a release needing 0.0.6.
    async fn update_needing_bootloader(
        device: &mut Device,
        app: (&[u8], &FileEntry),
        bootloader: Option<(&[u8], &FileEntry)>,
    ) -> Result<(), OtaError> {
        let running_netcore = device.current_netcore;
        send(
            device,
            LinkMtu::Packet,
            &bootloader_release(),
            Images {
                device_type: "atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app.0,
                    manifest: app.1,
                }),
                netcore: None,
                app_version: version(),
                running_netcore,
                known_bootloader_floor: &semver::Version::new(0, 0, 5),
                bootloader: bootloader.map(|(bytes, manifest)| VerifiedImage { bytes, manifest }),
                running_app: old_version(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn newer_bootloader_is_staged_and_confirmed_before_the_application_round() {
        let app = APP;
        let bootloader = b"stage2 bootloader image";
        let app_file = file(app, None);
        let bootloader_file = file(bootloader, Some("0.0.6"));
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;

        update_needing_bootloader(
            &mut device,
            (app, &app_file),
            Some((bootloader, &bootloader_file)),
        )
        .await
        .expect("two-round update");

        let size = |bytes: &[u8]| Some(u32::try_from(bytes.len()).expect("size"));
        assert_eq!(
            device.flash.committed,
            [
                Staged {
                    bootloader: size(bootloader),
                    ..Staged::default()
                },
                Staged {
                    app: size(app),
                    ..Staged::default()
                },
            ]
        );
        assert_eq!(&device.flash.bootloader[..bootloader.len()], bootloader);
        assert_eq!(&device.flash.app[..app.len()], app);
        assert_eq!(device.bootloader, netcore_of("0.0.6"));
        assert_eq!(device.running_app, version());
    }

    #[tokio::test]
    async fn application_is_not_staged_when_the_unit_does_not_report_the_new_bootloader() {
        let app = APP;
        let bootloader = b"stage2 bootloader image";
        let app_file = file(app, None);
        let bootloader_file = file(bootloader, Some("0.0.6"));
        let mut device = Device::new(false);
        device.target_netcore = device.current_netcore;
        // The unit reverts the trial swap: it reconnects on the old bootloader.
        device.target_bootloader = netcore_of("0.0.5");

        let result = update_needing_bootloader(
            &mut device,
            (app, &app_file),
            Some((bootloader, &bootloader_file)),
        )
        .await;

        assert!(
            matches!(result, Err(OtaError::VersionMismatch)),
            "{result:?}"
        );
        assert_eq!(device.flash.committed.len(), 1);
        assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
    }

    #[tokio::test]
    async fn release_needing_a_bootloader_the_unit_cannot_take_is_refused_untouched() {
        type Bootloader<'a> = Option<(&'a [u8], &'a FileEntry)>;
        let app = APP;
        let bootloader = b"stage2 bootloader image";
        let old_bootloader = b"older stage2 bootloader";
        let app_file = file(app, None);
        let bootloader_file = file(bootloader, Some("0.0.6"));
        let old_bootloader_file = file(old_bootloader, Some("0.0.5"));

        let mut cannot_take = Device::new(false);
        cannot_take.supported = Image::Application.bit() | Image::NetCore.bit();
        let cases: [(Device, Bootloader<'_>); 3] = [
            (cannot_take, Some((bootloader, &bootloader_file))),
            (Device::new(false), None),
            (
                Device::new(false),
                Some((old_bootloader, &old_bootloader_file)),
            ),
        ];
        for (index, (mut device, bootloader)) in cases.into_iter().enumerate() {
            let result = update_needing_bootloader(&mut device, (app, &app_file), bootloader).await;

            assert!(
                matches!(result, Err(OtaError::BootloaderFloor { .. })),
                "case {index}: {result:?}"
            );
            assert_eq!(device.flash.committed.len(), 0, "case {index}");
            assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
            assert!(device.flash.bootloader.iter().all(|byte| *byte == 0xff));
        }
    }

    /// The round that follows a USB recovery whose stage2 refused the net core: the target
    /// application already runs and only the net core is missing.
    async fn update_netcore_only(
        device: &mut Device,
        app: (&[u8], &FileEntry),
        netcore: (&[u8], &FileEntry),
    ) -> Result<(), OtaError> {
        let running_netcore = device.current_netcore;
        send(
            device,
            LinkMtu::Packet,
            &entry(),
            Images {
                device_type: "atslite1",
                application: None,
                app_a: None,
                app_b: Some(VerifiedImage {
                    bytes: app.0,
                    manifest: app.1,
                }),
                netcore: Some(VerifiedImage {
                    bytes: netcore.0,
                    manifest: netcore.1,
                }),
                app_version: version(),
                running_netcore,
                known_bootloader_floor: &semver::Version::new(1, 0, 0),
                bootloader: None,
                running_app: version(),
            },
        )
        .await
    }

    #[tokio::test]
    async fn net_core_round_after_recovery_stages_only_the_net_core_and_waits_for_stage1() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        let mut device = Device::new(false);
        device.running_app = version();
        // Stage1 has not confirmed the running stage2 for the first three `Begin` requests.
        device.busy_begins = 3;

        update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file))
            .await
            .expect("net-core round");

        assert_eq!(
            device.flash.committed,
            [Staged {
                netcore: Some(u32::try_from(netcore.len()).expect("size")),
                ..Staged::default()
            }]
        );
        assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
        assert!(device.flash.app.iter().all(|byte| *byte == 0xff));
    }

    #[tokio::test]
    async fn net_core_round_gives_up_when_stage1_never_confirms() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        let mut device = Device::new(false);
        device.running_app = version();
        device.busy_begins = usize::MAX;

        let result =
            update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file)).await;

        assert!(
            matches!(result, Err(OtaError::Device(Code::Starting))),
            "{result:?}"
        );
        assert_eq!(device.flash.committed.len(), 0);
    }

    #[tokio::test]
    async fn sensor_failure_wins_even_when_hello_reports_the_target_versions() {
        let app = APP;
        let netcore = b"network core image";
        let app_file = file(app, None);
        let netcore_file = file(netcore, Some("0.1.0"));
        for reported in ["0.0.3", "0.1.0"] {
            let mut device = Device::new(false);
            device.running_app = version();
            device.target_netcore = netcore_of(reported);
            device.sensor_failed = true;

            let result =
                update_netcore_only(&mut device, (app, &app_file), (netcore, &netcore_file)).await;

            assert!(
                matches!(result, Err(OtaError::SensorFailed)),
                "reconnect reporting {reported}: {result:?}"
            );
        }
    }
}
