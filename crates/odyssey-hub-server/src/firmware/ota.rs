//! Radio OTA session shared by every device that stages images over a link.
//!
//! [`send`] runs the whole update against an [`OtaTransport`]: check the
//! bootloader and net-core floors, stage the net core (when it has to change)
//! and the application, commit, then wait for the unit to come back reporting
//! the new versions. Frame and status layouts are in `odyssey_protocol::ota`;
//! the device side is `better_ota`'s receiver.
//!
//! The session is identical for every device. Only the way a frame reaches the
//! unit differs, and that is what each [`OtaTransport`] supplies:
//!
//! - ATS Lite: `RadioOtaTransport` in odyssey-desktop's
//!   `firmware_update/update_task.rs`. Frames go through the hub's
//!   `exchange_ota` RPC and out through `VmDevice::ota_exchange` over the device's selected
//!   link, BLE through a mux dongle. Chunking is [`LinkMtu::Packet`].
//! - Marker control board: `MarkerOtaTransport` in `accessories/ota.rs`. Frames
//!   go to the marker's OTA GATT characteristic, either on the host's own
//!   Bluetooth adapter or relayed by an Odyssey dongle (`accessories/transport.rs`
//!   picks which). Chunking is [`LinkMtu::Marker`].
//!
//! The dongle's own firmware never takes this path; it is updated over USB DFU.
//! Bootloaders never take it either: only an application and a net core are
//! sent, so a release that needs a newer bootloader than the unit is known to
//! run is refused up front and has to be installed over USB.

use odyssey_firmware_manifest::{FileEntry, FirmwareEntry};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ota::{self, Code, Image, Request, Status};
use sha2::Digest as _;

use crate::firmware::firmware_semver;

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
    #[error("device did not return expected application/net-core versions after reboot")]
    VersionMismatch,
}

/// Carries one OTA request frame to the device and returns its status reply.
///
/// The transport owns the link, including the reconnect after the commit
/// reboots the unit. It reports failures as text; [`send`] wraps them in
/// [`OtaError::Transport`].
pub trait OtaTransport {
    fn exchange(
        &mut self,
        frame: &[u8],
    ) -> impl Future<Output = Result<[u8; ota::STATUS_LEN], String>>;
    /// Reconnects and reports whether the unit now runs exactly `app_version` and,
    /// when `netcore_version` is given, exactly that net core. The net core is read
    /// from the unit's `Hello` after the reconnect, never from OTA status.
    fn verify_reconnected(
        &mut self,
        app_version: &FirmwareVersion,
        netcore_version: Option<&FirmwareVersion>,
    ) -> impl Future<Output = Result<bool, String>>;
    /// Largest request frame in bytes the link carries now. A marker link learns it during
    /// the first exchange, so [`send`] reads it after the `Begin` request.
    fn max_frame(&self) -> usize {
        ota::MAX_FRAME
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
    /// `requires_bootloader` is above it is refused before any radio traffic.
    /// ATS Lite reports it over the control channel (`Device::bootloader_version`); see
    /// `RADIO_OTA_MIN_BOOTLOADER` in odyssey-desktop's
    /// `firmware_update/update_manager.rs` for why. Marker physical-provisioning
    /// generations define their compatible floor in `accessories/ota.rs`.
    pub known_bootloader_floor: &'a semver::Version,
}

async fn exchange<T: OtaTransport>(
    transport: &mut T,
    request: Request<'_>,
) -> Result<Status, OtaError> {
    let mut frame = [0; ota::MAX_FRAME];
    let length = request.encode(&mut frame).map_err(OtaError::Status)?;
    let reply = transport
        .exchange(&frame[..length])
        .await
        .map_err(OtaError::Transport)?;
    let status = Status::decode(&reply).map_err(OtaError::Status)?;
    if status.error != Code::Ok {
        return Err(OtaError::Device(status.error));
    }
    Ok(status)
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
    for (index, chunk) in bytes.chunks(chunk_size).enumerate() {
        let offset = index * chunk_size;
        let offset =
            u32::try_from(offset).map_err(|_conversion_error| OtaError::InvalidImage("image"))?;
        let status = exchange(
            transport,
            Request::Data {
                offset,
                data: chunk,
            },
        )
        .await?;
        let expected = offset
            .checked_add(
                u32::try_from(chunk.len())
                    .map_err(|_conversion_error| OtaError::InvalidImage("image"))?,
            )
            .ok_or(OtaError::InvalidImage("image"))?;
        let final_chunk_staged =
            expected == size && status.receiving.is_none() && status.staged & image.bit() != 0;
        if status.offset != expected && !final_chunk_staged {
            return Err(OtaError::Offset {
                expected,
                actual: status.offset,
            });
        }
    }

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
/// Both images are staged before a single commit, and any failure before it
/// aborts the staged data, so the running firmware is untouched. The net core
/// is staged first, and only when the release carries a newer one than the
/// unit runs.
///
/// # Errors
///
/// Returns an [`OtaError`] when the transport fails, the device rejects or does not
/// support the update, an image is missing or fails validation, a transfer is not
/// acknowledged at the expected offset, or the device does not report the new versions
/// after reboot. A failed transfer is aborted on the device before the error returns.
pub async fn send<T: OtaTransport>(
    transport: &mut T,
    link: LinkMtu,
    entry: &FirmwareEntry,
    images: Images<'_>,
) -> Result<(), OtaError> {
    if entry.requires_bootloader > *images.known_bootloader_floor {
        return Err(OtaError::BootloaderFloor {
            floor: entry.requires_bootloader.to_string(),
            known: images.known_bootloader_floor.to_string(),
        });
    }

    let status = exchange(transport, Request::Query).await?;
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
    // The device keeps its session across BLE drops; a stale one answers Begin with Busy.
    if status.receiving.is_some() || status.staged != 0 {
        exchange(transport, Request::Abort).await?;
    }
    if needs_netcore {
        if status.supported & Image::NetCore.bit() == 0 {
            return Err(OtaError::ImageUnsupported(Image::NetCore));
        }
        let netcore = images.netcore.ok_or(OtaError::MissingImage("net-core"))?;
        transfer_safely(transport, Image::NetCore, netcore.bytes, link).await?;
    }
    transfer_safely(transport, app_image, application.bytes, link).await?;
    let status = match exchange(transport, Request::Query).await {
        Ok(status) => status,
        Err(error) => {
            let _ = exchange(transport, Request::Abort).await;
            return Err(error);
        }
    };
    let staged = app_image.bit()
        | if needs_netcore {
            Image::NetCore.bit()
        } else {
            0
        };
    if status.staged & staged != staged {
        let error = OtaError::NotStaged(if needs_netcore {
            Image::NetCore
        } else {
            app_image
        });
        let _ = exchange(transport, Request::Abort).await;
        return Err(error);
    }

    // The commit reboots the unit, so its acknowledgement can be lost with the
    // link. The versions seen after reconnecting are the authority.
    let committed = exchange(transport, Request::Commit).await;
    // A unit that answers the commit with an error did not commit and will not reboot.
    if let Err(error @ OtaError::Device(_)) = committed {
        return Err(error);
    }
    let verified = transport
        .verify_reconnected(&images.app_version, expected_netcore.as_ref())
        .await
        .map_err(OtaError::Transport)?;
    if !verified {
        return Err(OtaError::VersionMismatch);
    }
    if let Err(error) = committed {
        tracing::debug!(?error, "OTA commit acknowledgement lost during reconnect");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use better_ota::{Action, Receiver, Slots};
    use firmware_image::Component;
    use odyssey_firmware_manifest::{FileEntry, FirmwareEntry};
    use odyssey_protocol::ota::{self, Code, Image, Request};
    use sha2::Digest as _;

    use super::{
        FirmwareVersion, Images, LinkMtu, OtaError, OtaTransport, VerifiedImage, exchange, send,
        transfer,
    };

    struct Flash {
        app: Vec<u8>,
        netcore: Vec<u8>,
        commits: usize,
        headers: Vec<(Image, [u8; firmware_image::DFU_HEADER_LEN])>,
        headers_at_commit: usize,
    }

    impl Flash {
        fn new() -> Self {
            Self {
                app: vec![0xff; 256],
                netcore: vec![0xff; 256],
                commits: 0,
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
            };
            std::future::ready(range(memory.len(), offset, data.len()).map(|range| {
                data.copy_from_slice(&memory[range]);
            }))
        }

        fn component(&self, image: Image) -> Component {
            match image {
                Image::Application => Component::Lite1App,
                Image::NetCore => Component::Lite1NetCore,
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

        fn commit(
            &mut self,
            _app_size: Option<u32>,
            _netcore_size: Option<u32>,
        ) -> impl Future<Output = Result<(), Code>> {
            self.headers_at_commit = self.headers.len();
            self.commits += 1;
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
        current_netcore: FirmwareVersion,
        app_version: FirmwareVersion,
        target_netcore: FirmwareVersion,
        corrupt_next_data: bool,
        reset: bool,
        protocol_version: u8,
        refuse_commit: Option<Code>,
    }

    impl Device {
        fn new(corrupt_next_data: bool) -> Self {
            Self {
                receiver: Receiver::new(),
                flash: Flash::new(),
                slot: 2,
                current_netcore: netcore_of("0.0.3"),
                app_version: version(),
                target_netcore: netcore_of("0.1.0"),
                corrupt_next_data,
                reset: false,
                protocol_version: odyssey_protocol::OTA_PROTOCOL_REVISION,
                refuse_commit: None,
            }
        }
    }

    impl OtaTransport for Device {
        async fn exchange(&mut self, frame: &[u8]) -> Result<[u8; ota::STATUS_LEN], String> {
            let mut frame = frame.to_vec();
            if self.corrupt_next_data && frame.first() == Some(&2) && frame.len() > 5 {
                frame[5] ^= 1;
                self.corrupt_next_data = false;
            }
            if let (Some(code), Ok(Request::Commit)) = (self.refuse_commit, Request::decode(&frame))
            {
                let mut status = self
                    .receiver
                    .status(self.slot, Image::Application.bit() | Image::NetCore.bit());
                status.error = code;
                return Ok(status.encode());
            }
            match self.receiver.handle(&mut self.flash, &frame).await {
                Ok(Action::Reset) => self.reset = true,
                Ok(Action::Continue) | Err(_) => {}
            }
            let status = self
                .receiver
                .status(self.slot, Image::Application.bit() | Image::NetCore.bit());
            let mut bytes = status.encode();
            bytes[0] = self.protocol_version;
            Ok(bytes)
        }

        fn verify_reconnected(
            &mut self,
            app_version: &FirmwareVersion,
            netcore_version: Option<&FirmwareVersion>,
        ) -> impl Future<Output = Result<bool, String>> {
            std::future::ready(Ok(self.reset
                && *app_version == self.app_version
                && netcore_version.is_none_or(|expected| *expected == self.target_netcore)))
        }
    }

    fn version() -> FirmwareVersion {
        "1.2.3-nightly.20261210.t103752.gf6829a8826cc"
            .parse()
            .expect("valid identity")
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
            assert_eq!(device.flash.commits, 0);
            assert_eq!(device.flash.headers.len(), 0);
        }
    }
    #[tokio::test]
    async fn stages_target_bank_and_netcore_before_one_commit() {
        let app_a = b"wrong bank application image";
        let app_b = b"target bank application image";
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
            },
        )
        .await
        .expect("complete radio update");

        assert_eq!(device.flash.commits, 1);
        assert!(device.reset);
        assert_eq!(&device.flash.app[..app_b.len()], app_b);
        assert_eq!(&device.flash.netcore[..netcore.len()], netcore);
    }

    #[tokio::test]
    async fn checksum_failure_never_commits_and_can_recover_over_usb() {
        let app = b"valid application image";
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
            },
        )
        .await;

        let error = result.expect_err("corrupted checksum must stop before commit");
        assert!(
            matches!(&error, OtaError::Device(Code::Checksum)),
            "unexpected OTA failure: {error:?}"
        );
        assert!(error.to_string().contains("USB"));
        assert_eq!(device.flash.commits, 0);
        assert!(!device.reset);
        let status = device
            .receiver
            .status(device.slot, Image::Application.bit() | Image::NetCore.bit());
        assert_eq!(status.receiving, None);
        assert_eq!(status.staged, 0);
    }

    #[tokio::test]
    async fn interrupted_receiving_session_is_aborted_before_retry() {
        let stale = b"interrupted application image";
        let app = b"retried application image";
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

        assert_eq!(device.flash.commits, 1);
        assert_eq!(&device.flash.app[..app.len()], app);
    }

    #[tokio::test]
    async fn staged_session_is_aborted_before_retry() {
        let stale = b"staged but never committed";
        let app = b"retried application image";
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

        assert_eq!(device.flash.commits, 1);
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
            },
        )
        .await
    }

    #[tokio::test]
    async fn device_builds_headers_from_component_size_and_sha256_before_commit() {
        let app = b"application image";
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
        assert_eq!(device.flash.commits, 1);
    }

    #[tokio::test]
    async fn legacy_ats_lite_updates_over_ota_on_the_header_format_stage2() {
        let app = b"legacy unsigned application";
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
            },
        )
        .await
        .expect("legacy ATS Lite has no factory-update boundary");
        assert_eq!(device.flash.commits, 1);
        assert_eq!(&device.flash.app[..app.len()], app);
    }

    #[tokio::test]
    async fn netcore_update_is_confirmed_only_by_the_exact_manifest_identity() {
        let app = b"application image";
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
            }
        }
    }

    #[tokio::test]
    async fn netcore_at_or_above_the_manifest_is_not_sent_again() {
        let app = b"application image";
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
        let app = b"application image";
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
        let app = b"application image";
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
            assert_eq!(device.flash.commits, 0);
            assert!(!device.reset);
        }
    }
}
