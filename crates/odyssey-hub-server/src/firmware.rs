//! Firmware manifest loading and DFU update support.

mod dfu_download;
pub mod dongle;
/// Sends complete application and net-core images over acknowledged OTA transports.
pub mod ota;
pub mod pack;
use std::num::NonZeroU8;
use std::time::Duration;

use backon::{ConstantBuilder, Retryable as _};
use dfu_nusb::DfuNusb;
pub use firmware_image::Component as DfuComponent;
use firmware_image::{DFU_HEADER_LEN, dfu_header};
use futures::io::{AsyncReadExt as _, Cursor};
use nusb::MaybeFuture as _;
use odyssey_firmware_manifest::asset_filename;
pub use odyssey_firmware_manifest::{
    DeviceManifest, FileEntry, FirmwareEntry, FirmwareManifest, ReleaseSource,
    installable_by_update,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_version::legacy_bootloader_version;
use sha2::{Digest as _, Sha256};
use thiserror::Error;

use crate::policy;

/// The manifest's device type name for each known (VID, PID).
pub const DEVICE_MAP: &[(u16, u16, &str)] = &[
    (0x1915, 0x5210, "legacy-atslite1"),
    (0x1915, 0x5211, "atslite1"),
    (0x1915, 0x5212, "dongle"),
    (0x1915, 0x5213, "marker-control-board"),
];

/// The product id a device enumerates under while its bootloader is running.
///
/// The bootloaders add 0x10 to the application's id. That tells the two modes
/// apart from the device descriptor alone, so bcdDevice can carry the
/// bootloader's own version while it is in charge. It is an offset because
/// 0x5210 and 0x5211 already have bit 4 set, so setting the bit would not be
/// reversible.
pub const fn bootloader_pid(app_pid: u16) -> u16 {
    app_pid + 0x10
}

/// The application's product id for a device currently in its bootloader.
pub const fn app_pid(pid: u16) -> u16 {
    pid - 0x10
}

fn legacy_bootloader_semver(bcd_device: u16) -> Option<semver::Version> {
    if bcd_device & 0xF000 == 0xF000 {
        let [major, minor, patch] = legacy_bootloader_version(bcd_device & 0x0FFF)?;
        return Some(semver::Version::new(
            major.into(),
            minor.into(),
            patch.into(),
        ));
    }
    None
}

/// Whether `manifest` is a newer version than `device`.
pub fn version_newer(device: [u32; 3], manifest: [u32; 3]) -> bool {
    if manifest[0] != device[0] {
        return manifest[0] > device[0];
    }
    if manifest[1] != device[1] {
        return manifest[1] > device[1];
    }
    manifest[2] > device[2]
}

/// The manifest device type of a VID/PID, if it is a known device.
pub fn device_type_from_vid_pid(vid: u16, pid: u16) -> Option<&'static str> {
    DEVICE_MAP
        .iter()
        .find(|(v, p, _)| *v == vid && *p == pid)
        .map(|(_, _, name)| *name)
}

/// The VID, PID and device type name of a known product id.
pub fn device_info_from_pid(pid: u16) -> Option<(u16, u16, &'static str)> {
    DEVICE_MAP
        .iter()
        .find(|(_, p, _)| *p == pid)
        .map(|&(v, p, name)| (v, p, name))
}

/// The exact manifest schema version this build understands.
///
/// A schema change that alters field meaning makes this build reject older and
/// newer manifests alike, so a host never acts on entries it would misread.
pub const SUPPORTED_MANIFEST_VERSION: u32 = 2;

/// Network and offline-pack failures keep their concrete source errors.
/// Callers tell an incompatible manifest from an incomplete pack by variant,
/// without inspecting the user-facing message.
#[derive(Debug, Error)]
pub enum FirmwareSourceError {
    #[error(
        "unsupported firmware manifest version {0}; this build requires {SUPPORTED_MANIFEST_VERSION}"
    )]
    ManifestVersion(u32),
    #[error("SHA256 mismatch: expected {expected}, got {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error("firmware size mismatch: expected {expected} bytes, received {actual}")]
    ImageSize { expected: u64, actual: u64 },
    #[error("This marker firmware requires a USB connection.")]
    MarkerUsbOnly,
    #[error(
        "There is no firmware pack in {dir}: {manifest} is missing. Unpack the Odyssey offline firmware pack into that folder."
    )]
    MissingPack {
        dir: std::path::PathBuf,
        manifest: String,
    },
    #[error("could not read firmware pack file {path}")]
    Read {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not a firmware manifest")]
    Manifest {
        path: std::path::PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("The firmware pack in {dir} has no complete release.{details}")]
    IncompletePack {
        dir: std::path::PathBuf,
        details: String,
    },
}

/// The complete releases in the firmware pack.
///
/// # Errors
/// Returns pack errors for a missing, unreadable, malformed, unsupported, or
/// incomplete pack.
pub fn load_manifest() -> Result<FirmwareManifest, FirmwareSourceError> {
    let dir = policy::firmware_pack_dir();
    let loaded = pack::load_manifest(&dir)?;
    for dropped in &loaded.dropped {
        tracing::warn!(
            "Firmware pack: not offering {} {}: {}",
            dropped.device,
            dropped.version,
            dropped.problems.join("; ")
        );
    }
    Ok(loaded.manifest)
}

/// What a manifest offers one device, given the desktop doing the offering and
/// the net core the unit is running.
///
/// `held_back` and `net_core_blocked` only ever name entries newer than
/// `offered`: an older entry that was skipped is not news.
#[derive(Debug, Clone, Copy)]
pub struct FirmwareOffer<'a> {
    /// Newest compatible release for this desktop, unit and bootloader.
    pub offered: Option<&'a FirmwareEntry>,
    /// Newer release held back by minimum desktop version.
    pub held_back: Option<&'a FirmwareEntry>,
    /// Newer release held back by running net-core floor.
    pub net_core_blocked: Option<&'a FirmwareEntry>,
    /// Newer release blocked by a factory-update boundary between the unit's bootloader and its floor.
    pub format_blocked: Option<&'a FirmwareEntry>,
}

/// Chooses firmware for a device type.
///
/// Entries are published newest-first. Cross-major and cross-minor updates are
/// allowed: the manifest says what a device should run, and refusing to cross
/// a minor would strand devices on a line that is no longer built. An entry
/// whose `min_desktop` is above `desktop`, or cannot be read, is not
/// installable here. Neither is one whose `requires_netcore` is above
/// `running_netcore`, the identity the unit reports (`0.0.0` when it reports
/// none, which never satisfies a floor above `0.0.0`). A prerelease sorts below
/// its release. An entry skipped for both reasons counts as held back by the
/// desktop.
pub fn select_firmware<'a>(
    manifest: &'a FirmwareManifest,
    device_type: &str,
    desktop: &semver::Version,
    running_netcore: &semver::Version,
) -> FirmwareOffer<'a> {
    select_firmware_with_bootloader(manifest, device_type, desktop, running_netcore, None)
}

/// Selects firmware while enforcing the device's oldest updatable bootloader.
///
/// An unknown actual bootloader counts as `0.0.0`, so it blocks every entry
/// when that floor is above `0.0.0`. See [`installable_by_update`].
pub fn select_firmware_with_bootloader<'a>(
    manifest: &'a FirmwareManifest,
    device_type: &str,
    desktop: &semver::Version,
    running_netcore: &semver::Version,
    actual_bootloader: Option<&semver::Version>,
) -> FirmwareOffer<'a> {
    let mut offer = FirmwareOffer {
        offered: None,
        held_back: None,
        net_core_blocked: None,
        format_blocked: None,
    };
    let Some(device) = manifest.devices.get(device_type) else {
        return offer;
    };
    for entry in &device.firmwares {
        let desktop_ok = if let Ok(min) = semver::Version::parse(&entry.min_desktop) {
            *desktop >= min
        } else {
            tracing::warn!(
                "Firmware {} has an unreadable min_desktop {:?}; not offering it",
                entry.version,
                entry.min_desktop
            );
            false
        };
        if !desktop_ok {
            offer.held_back.get_or_insert(entry);
        } else if !installable_by_update(
            &device.oldest_updatable_bootloader,
            entry,
            actual_bootloader,
        ) {
            offer.format_blocked.get_or_insert(entry);
        } else if entry
            .requires_netcore
            .cmp_precedence(running_netcore)
            .is_gt()
        {
            offer.net_core_blocked.get_or_insert(entry);
        } else {
            offer.offered = Some(entry);
            return offer;
        }
    }
    offer
}

/// The net core identity to judge a unit by, or `None` when the hub has no settled
/// reading of it (`Device::netcore_known`).
///
/// The application reports no version until its BLE controller has answered, which
/// is also what a unit shows for a while after every reboot or transport swap, so
/// an unsettled reading must not be judged. An unknown version that stays after
/// the hub's last retry is the net core's real answer: it predates version
/// reporting, and judges as `0.0.0`.
pub fn known_netcore_version(settled: bool, reported: FirmwareVersion) -> Option<semver::Version> {
    settled.then(|| firmware_semver(reported).unwrap_or_else(|| semver::Version::new(0, 0, 0)))
}

/// `version` as `SemVer`, `None` when the device reported no version.
///
/// Display of a [`FirmwareVersion`] is always valid `SemVer`: the Nightly and Dev
/// stamps are prerelease and build metadata of the numeric core.
pub fn firmware_semver(version: FirmwareVersion) -> Option<semver::Version> {
    semver::Version::parse(&version.known()?.to_string()).ok()
}

/// Whether offering `entry` to a unit changes anything worth a click.
///
/// A newer application always does. The same version does only as a repair: the
/// entry carries a net core above the one the unit reports, which is what a
/// failed net-core copy leaves behind once the application write has gone
/// through. Without this the unit sits on the bridge with a stale net core,
/// nothing newer is installable past its floor, and "run the update again" has
/// nothing to offer.
///
/// `running_netcore` is `None` when the net core's identity is not known, so
/// that "unknown" never counts as "behind" and offers a repair nobody needs.
/// [`known_netcore_version`] decides which readings are real.
pub fn is_worth_installing(
    entry: &FirmwareEntry,
    installed: [u32; 3],
    running_netcore: Option<&semver::Version>,
) -> bool {
    let Ok(version) = semver::Version::parse(&entry.version) else {
        return false;
    };
    let installed = semver::Version::new(
        u64::from(installed[0]),
        u64::from(installed[1]),
        u64::from(installed[2]),
    );
    if version > installed {
        return true;
    }
    version == installed
        && entry
            .files
            .get("net-core")
            .and_then(|file| file.version.as_ref())
            .zip(running_netcore)
            .is_some_and(|(carried, running)| carried.cmp_precedence(running).is_gt())
}

/// Fails unless `data` hashes to `expected_sha256`.
fn verify_sha256(data: &[u8], expected_sha256: &str) -> Result<(), FirmwareSourceError> {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let hash_hex = hex::encode(hasher.finalize());

    if hash_hex != expected_sha256 {
        return Err(FirmwareSourceError::HashMismatch {
            expected: expected_sha256.to_owned(),
            actual: hash_hex,
        });
    }
    Ok(())
}

/// Reads firmware bytes from the firmware pack and verifies them against the manifest.
///
/// The manifest's declared size bounds the read before hash validation.
///
/// # Errors
/// Returns pack read errors, [`FirmwareSourceError::ImageSize`] when the file's
/// size differs from the manifest, and [`FirmwareSourceError::HashMismatch`] when
/// SHA256 differs.
pub fn read_firmware(
    device_type: &str,
    source: ReleaseSource<'_>,
    filename: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<Vec<u8>, FirmwareSourceError> {
    let dir = policy::firmware_pack_dir();
    tracing::info!(
        "Reading {filename} from the firmware pack in {}",
        dir.display()
    );
    pack::read_file(
        &dir,
        device_type,
        source,
        filename,
        expected_sha256,
        expected_size,
    )
}

/// Reads a verified marker image with room for the Bluetooth trial tag.
///
/// # Errors
/// Returns pack errors or [`FirmwareSourceError::MarkerUsbOnly`] if the image
/// lacks the aligned footer required by the OTA receiver.
pub fn read_marker_ota(version: &str, file: &FileEntry) -> Result<Vec<u8>, FirmwareSourceError> {
    if file.size % 8 != 4 {
        return Err(FirmwareSourceError::MarkerUsbOnly);
    }
    let app = read_firmware(
        "marker-control-board",
        ReleaseSource::Application { version },
        "app",
        &file.sha256,
        file.size,
    )?;
    if !app.ends_with(b"OTA5") {
        return Err(FirmwareSourceError::MarkerUsbOnly);
    }
    Ok(app)
}

/// The VID/PID of the connected known device whose USB serial is `uuid` (its BLE MAC).
/// Serials encode the MAC as hex (e.g. "AABBCCDDEEFF"). Case, colons and dashes
/// are ignored.
pub fn find_device_vid_pid_by_uuid(uuid: &[u8; 6]) -> Option<(u16, u16)> {
    let uuid_hex = format!(
        "{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5]
    );
    let devices = nusb::list_devices().wait().ok()?;
    for dev in devices {
        for &(vid, pid, _device_type) in DEVICE_MAP {
            if dev.vendor_id() == vid
                && dev.product_id() == pid
                && let Some(serial) = dev.serial_number()
            {
                let serial_clean: String = serial.chars().filter(char::is_ascii_hexdigit).collect();
                if serial_clean.eq_ignore_ascii_case(&uuid_hex) {
                    return Some((vid, pid));
                }
            }
        }
    }
    None
}

/// The first known device type with a device connected, and its VID/PID.
pub fn find_any_known_device() -> Option<(u16, u16, &'static str)> {
    for &(vid, pid, device_type) in DEVICE_MAP {
        if find_device(vid, pid).is_ok() {
            return Some((vid, pid, device_type));
        }
    }
    None
}

/// Whether the device with `uuid` is connected and running its application. `false` when
/// it is absent, cannot be opened, or exposes the DFU-mode interface.
pub fn is_device_in_app_mode(uuid: &[u8; 6], vid: u16, pid: u16) -> bool {
    let Ok(info) = find_device_by_uuid(uuid, vid, pid) else {
        return false;
    };
    let Ok(device) = info.open().wait() else {
        return false;
    };

    // A DFU interface in DFU mode means the bootloader is running.
    if let Ok(interface_num) = find_dfu_interface(&device) {
        for config in device.configurations() {
            for interface in config.interfaces() {
                if interface.interface_number() != interface_num {
                    continue;
                }
                for alt in interface.alt_settings() {
                    if alt.class() == DFU_CLASS
                        && alt.subclass() == DFU_SUBCLASS
                        && alt.protocol() == DFU_PROTOCOL_DFU_MODE
                    {
                        return false;
                    }
                }
            }
        }
    }

    true
}

#[derive(Debug, Error)]
pub enum DfuError {
    #[error("Device not found")]
    DeviceNotFound,
    #[error("No suitable alt interface found for slot: {0}")]
    AltInterfaceNotFound(String),
    #[error("DFU interface not found on device")]
    DfuInterfaceNotFound,
    #[error("unrecognized legacy bootloader counter {0}")]
    UnknownBootloaderCounter(u16),
    #[error("bootloader has no readable SemVer in USB string descriptor 4")]
    UnreadableBootloaderVersion,
    #[error("could not read bootloader USB version descriptor")]
    BootloaderDescriptor(#[from] nusb::GetDescriptorError),
    #[error("invalid bootloader version")]
    InvalidBootloaderVersion(#[from] semver::Error),
    #[error("DFU image metadata does not match target bootloader generation")]
    IncompatibleDfuComponent,
    #[error("DFU image length exceeds protocol limit")]
    DfuImageTooLarge,
    #[error("DFU error: {0}")]
    Dfu(#[from] dfu_nusb::Error),
    #[error("USB error: {0}")]
    Usb(#[from] nusb::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

impl DfuError {
    /// Whether the bootloader answered a download with a DFU error status or state.
    ///
    /// Stage2 answers this way when it refuses a write to the shared net-core and
    /// bootloader staging area while stage1 has not confirmed the running stage2. A
    /// write that fails for another reason answers the same way, so a caller that
    /// treats this as a refusal must have another route for the image.
    #[must_use]
    pub fn is_status_refusal(&self) -> bool {
        matches!(
            self,
            Self::Dfu(dfu_nusb::Error::Dfu(
                dfu_core::Error::StatusError(_)
                    | dfu_core::Error::StateError(_)
                    | dfu_core::Error::InvalidState {
                        got: dfu_core::State::DfuError,
                        ..
                    }
            ))
        )
    }
}

/// DFU interface class/subclass, and the protocol byte that distinguishes the
/// bootloader from the runtime interface an application also exposes.
pub const DFU_CLASS: u8 = 0xFE;
pub const DFU_SUBCLASS: u8 = 0x01;
pub const DFU_PROTOCOL_DFU_MODE: u8 = 0x02;

/// The first USB device with this VID/PID.
///
/// # Errors
/// Returns [`DfuError::Usb`] if USB enumeration fails, or
/// [`DfuError::DeviceNotFound`] if no device has the requested VID/PID.
pub fn find_device(vid: u16, pid: u16) -> Result<nusb::DeviceInfo, DfuError> {
    nusb::list_devices()
        .wait()
        .map_err(DfuError::Usb)?
        .find(|dev| dev.vendor_id() == vid && dev.product_id() == pid)
        .ok_or(DfuError::DeviceNotFound)
}

/// Finds a USB device by VID/PID and UUID, matched against the USB serial number.
///
/// Both the application and the bootloader publish the UUID as the serial, so
/// this is the only safe way to pick one of several identical devices: flashing
/// resolves the device several times over, and the wrong match writes an image
/// into a device the user did not choose.
///
/// # Errors
/// Returns [`DfuError::Usb`] if USB enumeration fails, or
/// [`DfuError::DeviceNotFound`] if no matching serial is found.
pub fn find_device_by_uuid(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
) -> Result<nusb::DeviceInfo, DfuError> {
    let uuid_hex = format!(
        "{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5]
    );
    let candidates: Vec<_> = nusb::list_devices()
        .wait()
        .map_err(DfuError::Usb)?
        .filter(|dev| dev.vendor_id() == vid && dev.product_id() == pid)
        .collect();

    if let Some(dev) = candidates.iter().find(|dev| {
        dev.serial_number().is_some_and(|s| {
            let clean: String = s.chars().filter(char::is_ascii_hexdigit).collect();
            clean.eq_ignore_ascii_case(&uuid_hex)
        })
    }) {
        return Ok(dev.clone());
    }

    crate::migration::single_unidentifiable_device(candidates).ok_or(DfuError::DeviceNotFound)
}

/// The number of the first interface with the DFU class and subclass.
///
/// # Errors
/// Returns [`DfuError::DfuInterfaceNotFound`] if the device has no DFU interface.
pub fn find_dfu_interface(device: &nusb::Device) -> Result<u8, DfuError> {
    for config in device.configurations() {
        for interface in config.interfaces() {
            for alt in interface.alt_settings() {
                if alt.class() == DFU_CLASS && alt.subclass() == DFU_SUBCLASS {
                    return Ok(interface.interface_number());
                }
            }
        }
    }
    Err(DfuError::DfuInterfaceNotFound)
}

fn slot_label_matches(descriptor: &str, slot: &str) -> bool {
    descriptor
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|label| label == slot)
}

/// The alt setting whose string descriptor names `slot` (e.g. `APP`, `APP_A` or `APP_B`).
///
/// # Errors
/// Returns [`DfuError::AltInterfaceNotFound`] if no DFU alternate setting names `slot`.
pub fn find_alt_for_slot(
    device: &nusb::Device,
    interface_num: u8,
    slot: &str,
) -> Result<u8, DfuError> {
    for config in device.configurations() {
        for interface in config.interfaces() {
            if interface.interface_number() != interface_num {
                continue;
            }
            for alt in interface.alt_settings() {
                if alt.class() == DFU_CLASS && alt.subclass() == DFU_SUBCLASS {
                    // The alt setting's string descriptor names the slot it writes.
                    if let Some(string_index) = alt.string_index() {
                        let lang = device
                            .get_string_descriptor_supported_languages(Duration::from_secs(3))
                            .wait()
                            .ok()
                            .and_then(|mut langs| langs.next())
                            .unwrap_or_default();
                        if let Ok(desc) = device
                            .get_string_descriptor(string_index, lang, Duration::from_secs(3))
                            .wait()
                            && slot_label_matches(&desc, slot)
                        {
                            return Ok(alt.alternate_setting());
                        }
                    }
                }
            }
        }
    }
    Err(DfuError::AltInterfaceNotFound(slot.to_string()))
}

/// Selects the inactive dual-bank slot or the single-bank staging image.
/// Returns USB slot name, manifest file name and alternate setting.
///
/// # Errors
/// Returns [`DfuError::AltInterfaceNotFound`] if no application slot is exposed.
pub fn determine_target_slot(
    device: &nusb::Device,
    interface_num: u8,
) -> Result<(&'static str, &'static str, u8), DfuError> {
    let app_a_result = find_alt_for_slot(device, interface_num, "APP_A");
    let app_b_result = find_alt_for_slot(device, interface_num, "APP_B");

    match (app_a_result, app_b_result) {
        (Ok(alt), _) => {
            // APP_A is exposed, so bank B is active.
            tracing::info!(
                "DFU target: APP_A (alt {}), downloading app-a firmware",
                alt
            );
            Ok(("APP_A", "app-a", alt))
        }
        (_, Ok(alt)) => {
            // APP_B is exposed, so bank A is active.
            tracing::info!(
                "DFU target: APP_B (alt {}), downloading app-b firmware",
                alt
            );
            Ok(("APP_B", "app-b", alt))
        }
        _ => find_alt_for_slot(device, interface_num, "APP").map(|alt| ("APP", "app", alt)),
    }
}

/// [`determine_target_slot`] for the device with `uuid` while it runs its bootloader.
///
/// # Errors
/// Returns [`DfuError`] if the device cannot be found, opened, or inspected, or
/// does not expose a suitable application slot.
pub fn determine_target_slot_for_device(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
) -> Result<(&'static str, &'static str, u8), DfuError> {
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;
    let interface_num = find_dfu_interface(&device)?;
    determine_target_slot(&device, interface_num)
}

/// Parses `SemVer` with `u32` core components, keeping the Nightly identity in its string field.
pub fn parse_version(version: &str) -> Option<[u32; 3]> {
    let version = semver::Version::parse(version).ok()?;
    Some([
        u32::try_from(version.major).ok()?,
        u32::try_from(version.minor).ok()?,
        u32::try_from(version.patch).ok()?,
    ])
}

/// Finds a device that is currently running its bootloader.
///
/// Callers pass the application's product id throughout. The bootloader
/// enumerates under its own id, so the translation lives here instead of at
/// every call site.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found by UUID.
pub fn find_bootloader_by_uuid(
    uuid: &[u8; 6],
    vid: u16,
    app_pid: u16,
) -> Result<nusb::DeviceInfo, DfuError> {
    match find_device_by_uuid(uuid, vid, bootloader_pid(app_pid)) {
        Ok(info) => Ok(info),
        // Bootloaders that predate their own product id enumerate under the
        // application's id instead.
        Err(_) => crate::migration::find_bootloader_sharing_app_pid(*uuid, vid, app_pid),
    }
}

/// Reads the bootloader's `SemVer`, preferring the counter identity over the historical
/// descriptor-4 Cargo versions. The unversioned USB default `0x0010` yields `None`.
///
/// # Errors
/// Returns [`DfuError`] when the device is missing, reports unknown legacy
/// counter, or lacks a readable modern `SemVer`.
pub async fn read_bootloader_release_for_device(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
) -> Result<Option<semver::Version>, DfuError> {
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    read_bootloader_release(&info).await
}

async fn read_bootloader_release(
    info: &nusb::DeviceInfo,
) -> Result<Option<semver::Version>, DfuError> {
    let bcd_device = info.device_version();
    if bcd_device & 0xF000 == 0xF000 {
        return legacy_bootloader_semver(bcd_device)
            .map(Some)
            .ok_or(DfuError::UnknownBootloaderCounter(bcd_device & 0x0FFF));
    }

    if bcd_device == 0x0010 {
        return Ok(None);
    }
    let device = info.open().await?;
    let mut languages = device
        .get_string_descriptor_supported_languages(Duration::from_secs(3))
        .await?;
    let language = languages
        .next()
        .ok_or(DfuError::UnreadableBootloaderVersion)?;
    let descriptor = device
        .get_string_descriptor(
            const { NonZeroU8::new(4).expect("descriptor index 4 is nonzero") },
            language,
            Duration::from_secs(3),
        )
        .await?;
    Ok(Some(semver::Version::parse(&descriptor)?))
}

/// What the stage2 bootloader reports about itself while it enumerates in DFU mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DfuReport {
    /// Stage2's own release, `None` for a bootloader that predates the version record.
    pub bootloader: Option<semver::Version>,
    /// Net core version stage2 last installed or saw running. Unknown covers an empty
    /// descriptor and a stage2 that serves none.
    pub netcore: FirmwareVersion,
    /// The `odyssey_protocol::bootloader_diagnostics::DfuReason` token, `None` when stage2
    /// serves none. A token this build does not know is kept as served.
    pub reason: Option<String>,
}

/// Reads what the stage2 bootloader of the device with `uuid` reports in DFU mode.
///
/// # Errors
/// Returns [`DfuError`] when the device is missing or its bootloader version cannot be
/// read. Descriptors that stage2 does not serve read as unknown instead.
pub async fn read_dfu_report_for_device(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
) -> Result<DfuReport, DfuError> {
    use odyssey_protocol::bootloader_diagnostics::{DFU_REASON_INDEX, NETCORE_VERSION_INDEX};

    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let bootloader = read_bootloader_release(&info).await?;
    let bcd_device = info.device_version();
    // Counter-identified and unversioned bootloaders predate the diagnostic descriptors.
    if bcd_device & 0xF000 == 0xF000 || bcd_device == 0x0010 {
        return Ok(DfuReport {
            bootloader,
            ..DfuReport::default()
        });
    }
    let device = info.open().await?;
    let netcore = read_optional_descriptor(&device, NETCORE_VERSION_INDEX)
        .await
        .and_then(|text| text.parse::<FirmwareVersion>().ok())
        .unwrap_or_default();
    let reason = read_optional_descriptor(&device, DFU_REASON_INDEX).await;
    Ok(DfuReport {
        bootloader,
        netcore,
        reason,
    })
}

/// A string descriptor that an older stage2 stalls, or serves empty, reads as `None`.
async fn read_optional_descriptor(device: &nusb::Device, index: u8) -> Option<String> {
    let index = NonZeroU8::new(index)?;
    let timeout = Duration::from_secs(3);
    let language = device
        .get_string_descriptor_supported_languages(timeout)
        .await
        .ok()?
        .next()?;
    let text = device
        .get_string_descriptor(index, language, timeout)
        .await
        .ok()?;
    (!text.is_empty()).then_some(text)
}

/// Whether the device is running its bootloader right now.
///
/// Only DFU-mode interfaces count. Applications expose a runtime DFU interface too.
pub fn is_device_in_dfu_mode(uuid: &[u8; 6], vid: u16, pid: u16) -> bool {
    find_bootloader_by_uuid(uuid, vid, pid).is_ok_and(|info| {
        info.interfaces().any(|i| {
            i.class() == DFU_CLASS
                && i.subclass() == DFU_SUBCLASS
                && i.protocol() == DFU_PROTOCOL_DFU_MODE
        })
    })
}

/// Finds the alt setting that writes the stage2 bootloader itself.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found, opened, or inspected,
/// or does not expose its bootloader alternate setting.
pub fn find_bootloader_alt_for_device(uuid: &[u8; 6], vid: u16, pid: u16) -> Result<u8, DfuError> {
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;
    let interface_num = find_dfu_interface(&device)?;
    find_alt_for_slot(&device, interface_num, "BOOTLOADER")
}

/// Finds the alt setting that writes the nRF5340 net core image.
///
/// The stage2 bootloader serves it, so the device must already be in DFU mode.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found, opened, or inspected,
/// or does not expose its net-core alternate setting.
pub fn find_netcore_alt_for_device(uuid: &[u8; 6], vid: u16, pid: u16) -> Result<u8, DfuError> {
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;
    let interface_num = find_dfu_interface(&device)?;
    find_alt_for_slot(&device, interface_num, NETCORE_ALT_LABEL)
}

/// The application cannot run on any bootloader this device will end up with.
#[derive(Debug, PartialEq, Eq)]
pub struct BootloaderTooOld {
    pub required: semver::Version,
}

impl std::fmt::Display for BootloaderTooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "no available bootloader meets required version {}",
            self.required
        )
    }
}

impl std::error::Error for BootloaderTooOld {}

/// Decides whether to flash the published bootloader and whether the application's floor
/// holds.
///
/// # Errors
/// Returns [`BootloaderTooOld`] if neither running nor published version reaches
/// the application's required minimum.
pub fn plan_bootloader(
    running: Option<&semver::Version>,
    published: Option<&semver::Version>,
    requires: &semver::Version,
) -> Result<bool, BootloaderTooOld> {
    let flash = published.is_some_and(|published| {
        running.is_none_or(|running| published.cmp_precedence(running).is_gt())
    });
    let ending_at = if flash { published } else { running };
    if !requires
        .cmp_precedence(&semver::Version::new(0, 0, 0))
        .is_eq()
        && ending_at.is_none_or(|version| version.cmp_precedence(requires).is_lt())
    {
        return Err(BootloaderTooOld {
            required: requires.clone(),
        });
    }
    Ok(flash)
}

/// Whether the bootloader reports exactly the version written.
pub fn bootloader_took_update(now: Option<&semver::Version>, published: &semver::Version) -> bool {
    now == Some(published)
}

/// DFU alt setting label under which the stage2 bootloader exposes the net core.
const NETCORE_ALT_LABEL: &str = "NET";

/// The unit is not running the net core the application needs before it may be
/// installed.
#[derive(Debug, PartialEq, Eq)]
pub struct NetCoreTooOld {
    pub required: semver::Version,
}

impl std::fmt::Display for NetCoreTooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "this firmware needs the net core to be running version {} or newer before it is installed; \
             install the earlier firmware that carries it first",
            self.required
        )
    }
}

impl std::error::Error for NetCoreTooOld {}

/// Decides whether the net core has to be written, and whether the update is
/// allowed at all.
///
/// `running` is what the device last reported, `0.0.0` when it reported nothing:
/// firmware that predates the property, a net core that did not answer, or a
/// device that is in the bootloader. Unknown is treated as the oldest possible,
/// so it is replaced whenever a version is published and never satisfies a
/// `requires` above `0.0.0`, which itself means no floor.
///
/// Returns whether to flash `published`. As for the bootloader, replacing a
/// superseded image and refusing below the floor are separate rules, but the
/// floor is judged against `running` alone: nothing reports the net core between
/// writing it and the new application running, so the version this update
/// publishes can never vouch for its own `requires`. See [`plan_update_steps`].
///
/// # Errors
/// Returns [`NetCoreTooOld`] if the running net-core version is below the
/// application's required minimum.
pub fn plan_netcore(
    running: &semver::Version,
    published: Option<&semver::Version>,
    requires: &semver::Version,
) -> Result<bool, NetCoreTooOld> {
    if *requires != semver::Version::new(0, 0, 0) && running.cmp_precedence(requires).is_lt() {
        return Err(NetCoreTooOld {
            required: requires.clone(),
        });
    }
    Ok(published.is_some_and(|published| published.cmp_precedence(running).is_gt()))
}

/// Whether a net core reads back as the image just written.
///
/// An exact match is required, for the same reason as the bootloader: a higher
/// identity is as much a mismatch between image and manifest as a lower one. A
/// net core that reports nothing (`0.0.0`) never matches, since a copy that
/// failed leaves it silent.
pub fn netcore_took_update(now: &semver::Version, published: &semver::Version) -> bool {
    now == published
}

/// One stage of a firmware update, in the order a host performs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStep {
    /// Write the published net core image through the bootloader. The net core
    /// bootloader copies it into net flash afterwards, while the device sits in
    /// the stage2 bootloader awaiting an application.
    FlashNetCore,
    /// Read the net core identity back from the running application and require
    /// it to equal the published one ([`netcore_took_update`]).
    VerifyNetCore,
    /// The bootloader and application session: detach if needed, optional
    /// bootloader update, application image, and the check that the device
    /// returns.
    WriteApplication,
}

/// Orders the stages of an update for one device.
///
/// When the net core has to be written the order is always net core, then
/// application, then read-back. The stage2 bootloader leaves the device in DFU
/// mode after a net core update, so the only way on is writing the application,
/// and nothing reports the net core while the device is in the bootloader: the
/// read-back needs the new application running and relaying the identity.
/// Consequently `requires` is enforced against the net core the device already
/// runs, never against the one this update installs, and the read-back after the
/// application is written only detects a copy that failed silently. A device
/// left in that state keeps its old net core and reports it (or nothing), and
/// running the update again retries.
///
/// When nothing needs flashing the update is only the application. An
/// unreported net core counts as `0.0.0`, so it is replaced whenever a version
/// is published and never satisfies a `requires` above `0.0.0`.
///
/// # Errors
/// Returns [`NetCoreTooOld`] if the running net-core version is below the
/// application's required minimum.
pub fn plan_update_steps(
    running: &semver::Version,
    published: Option<&semver::Version>,
    requires: &semver::Version,
) -> Result<Vec<UpdateStep>, NetCoreTooOld> {
    if !plan_netcore(running, published, requires)? {
        return Ok(vec![UpdateStep::WriteApplication]);
    }
    Ok(vec![
        UpdateStep::FlashNetCore,
        UpdateStep::WriteApplication,
        UpdateStep::VerifyNetCore,
    ])
}

/// Orders the stages of a recovery from stage2 DFU mode.
///
/// `reported` is the net core version stage2 serves at
/// [`NETCORE_VERSION_INDEX`](odyssey_protocol::bootloader_diagnostics::NETCORE_VERSION_INDEX),
/// `None` when it serves none. The net core is written unless it equals `published`, so an
/// unknown version is written. The application is always written. The floor is judged
/// against `reported` as in [`plan_update_steps`].
///
/// # Errors
/// Returns [`NetCoreTooOld`] if the reported net-core version is below the
/// application's required minimum.
pub fn plan_recovery_steps(
    reported: Option<&semver::Version>,
    published: Option<&semver::Version>,
    requires: &semver::Version,
) -> Result<Vec<UpdateStep>, NetCoreTooOld> {
    plan_netcore(
        reported.unwrap_or(&semver::Version::new(0, 0, 0)),
        published,
        requires,
    )?;
    if published.is_none_or(|published| reported == Some(published)) {
        return Ok(vec![UpdateStep::WriteApplication]);
    }
    Ok(vec![
        UpdateStep::FlashNetCore,
        UpdateStep::WriteApplication,
        UpdateStep::VerifyNetCore,
    ])
}

/// Opens the DFU interface of the device with `uuid`, in its bootloader, at alt `alt`.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found, opened, or claimed, or
/// if the DFU interface at `alt` cannot be opened.
pub async fn open_dfu_device(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    interface_num: u8,
    alt: u8,
) -> Result<DfuNusb, DfuError> {
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;
    let interface = device.claim_interface(interface_num).wait()?;
    let dfu = dfu_download::open_dfu(device, interface, alt).await?;
    Ok(dfu)
}

/// Sends DFU detach to a device running its application. It resets and
/// re-enumerates in its bootloader.
///
/// An immediate reset can interrupt the control transfer. Transfer errors count as
/// success only when the same device enumerates its DFU-mode interface within 10 s.
///
/// # Errors
/// Returns [`DfuError`] if the device cannot be found, opened, or claimed, if its
/// DFU interface cannot be opened, or if detach fails without subsequent DFU-mode
/// enumeration.
pub async fn send_dfu_detach(uuid: &[u8; 6], vid: u16, pid: u16) -> Result<(), DfuError> {
    let info = find_device_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;

    let interface_num = find_dfu_interface(&device)?;
    let interface = device.claim_interface(interface_num).wait()?;

    // The alt setting does not matter for detach.
    let dfu = dfu_download::open_dfu(device, interface, 0).await?;

    match dfu_download::detach(&dfu).await {
        Ok(()) if !dfu_download::will_detach(&dfu) => {
            // Host-reset devices acknowledge DETACH before the USB reset starts DFU.
            let _ = dfu_download::host_reset(dfu).await;
        }
        Ok(()) => {}
        Err(e) => {
            let reset_interrupted_transfer = matches!(
                &e,
                dfu_nusb::Error::Transfer(
                    nusb::transfer::TransferError::Stall
                        | nusb::transfer::TransferError::Fault
                        | nusb::transfer::TransferError::Disconnected
                )
            );
            if !dfu_download::will_detach(&dfu)
                || !reset_interrupted_transfer
                || wait_for_dfu_device(uuid, vid, pid, Duration::from_secs(10))
                    .await
                    .is_err()
            {
                return Err(e.into());
            }
            tracing::debug!("DFU bootloader enumerated after interrupted detach transfer: {e}");
        }
    }

    Ok(())
}

/// Flashes `firmware` into `slot` on the device with `uuid`.
///
/// The device must already be in its bootloader. `slot` is `APP_A` or `APP_B`,
/// written through alt setting `alt`. Progress is logged every 10%.
/// `metadata.component` must match the image's role, and the bootloader's format generation
/// must match the release's floor.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found, opened, or claimed, or
/// if the DFU transfer fails.
pub async fn flash_firmware(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    slot: &str,
    alt: u8,
    firmware: &[u8],
    metadata: &DfuMetadata,
) -> Result<(), DfuError> {
    flash_firmware_with_progress(uuid, vid, pid, slot, alt, firmware, metadata, |_, _| {}).await
}

/// Reader that logs download progress every 10% and reports each read to `callback`.
struct ProgressReader<R, F> {
    inner: R,
    total_size: usize,
    bytes_read: usize,
    last_logged_percent: usize,
    callback: Option<F>,
}

impl<R, F> ProgressReader<R, F> {
    fn new(inner: R, total_size: usize, callback: Option<F>) -> Self {
        Self {
            inner,
            total_size,
            bytes_read: 0,
            last_logged_percent: 0,
            callback,
        }
    }
}

impl<R: futures::io::AsyncRead + Unpin, F: FnMut(usize, usize) + Unpin> futures::io::AsyncRead
    for ProgressReader<R, F>
{
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let inner = std::pin::Pin::new(&mut self.inner);
        match inner.poll_read(cx, buf) {
            std::task::Poll::Ready(Ok(n)) => {
                self.bytes_read += n;
                let percent = (self.bytes_read * 100)
                    .checked_div(self.total_size)
                    .unwrap_or(100);

                let bytes_read = self.bytes_read;
                let total_size = self.total_size;

                if percent >= self.last_logged_percent + 10 || percent == 100 {
                    tracing::info!(
                        "DFU progress: {}/{} bytes ({}%)",
                        bytes_read,
                        total_size,
                        percent
                    );
                    self.last_logged_percent = (percent / 10) * 10;
                }

                if let Some(ref mut cb) = self.callback {
                    cb(bytes_read, total_size);
                }

                std::task::Poll::Ready(Ok(n))
            }
            other => other,
        }
    }
}

/// [`flash_firmware`], also calling `progress_callback` with (bytes written, total
/// bytes) during the download.
///
/// # Errors
/// Returns [`DfuError`] if the bootloader cannot be found, opened, or claimed, or
/// if the DFU transfer fails.
#[expect(
    clippy::too_many_arguments,
    reason = "Adds a progress callback to the existing flash_firmware parameters"
)]
pub async fn flash_firmware_with_progress<F>(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    slot: &str,
    alt: u8,
    firmware: &[u8],
    metadata: &DfuMetadata,
    progress_callback: F,
) -> Result<(), DfuError>
where
    F: FnMut(usize, usize) + Unpin,
{
    flash_image(
        uuid,
        vid,
        pid,
        slot,
        alt,
        firmware,
        metadata,
        progress_callback,
    )
    .await
}
#[derive(Debug, Clone)]
pub struct DfuMetadata {
    pub component: DfuComponent,
    pub requires_bootloader: semver::Version,
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared body of the two public flash functions, which take these separately"
)]
async fn flash_image<F>(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    slot: &str,
    alt: u8,
    firmware: &[u8],
    metadata: &DfuMetadata,
    mut progress: F,
) -> Result<(), DfuError>
where
    F: FnMut(usize, usize) + Unpin,
{
    let version = read_bootloader_release_for_device(uuid, vid, pid).await?;
    let use_metadata = transfer_uses_header(metadata, version.as_ref())?;
    let info = find_bootloader_by_uuid(uuid, vid, pid)?;
    let device = info.open().wait()?;
    let header = if use_metadata {
        let hash: [u8; 32] = Sha256::digest(firmware).into();
        Some(dfu_header(
            metadata.component,
            u32::try_from(firmware.len()).map_err(|_overflow| DfuError::DfuImageTooLarge)?,
            &hash,
        ))
    } else {
        None
    };
    let header_len = header.as_ref().map_or(0, |_| DFU_HEADER_LEN);
    let total = firmware
        .len()
        .checked_add(header_len)
        .ok_or(DfuError::DfuImageTooLarge)?;
    let transfer = u32::try_from(total).map_err(|_overflow| DfuError::DfuImageTooLarge)?;
    let interface = find_dfu_interface(&device)?;
    let interface = device.claim_interface(interface).wait()?;
    let dfu = dfu_download::open(device, interface, alt).await?;
    tracing::info!("Flashing {} bytes to slot {slot}", firmware.len());
    if let Some(header) = header {
        let reader = Cursor::new(header).chain(Cursor::new(firmware));
        let callback = move |written: usize, _total: usize| {
            progress(written.saturating_sub(DFU_HEADER_LEN), firmware.len());
        };
        let cursor = ProgressReader::new(reader, total, Some(callback));
        dfu_download::download(dfu, cursor, transfer).await?;
    } else {
        let cursor = ProgressReader::new(Cursor::new(firmware), total, Some(progress));
        dfu_download::download(dfu, cursor, transfer).await?;
    }
    Ok(())
}

/// Whether this transfer carries an integrity header (else raw image).
///
/// A bootloader that reports no version is raw. The stage2 image takes the format of the
/// running bootloader, not of the release's floor: a raw unit receives the stage2 that
/// brings it up to the header format. Other components must match the format their
/// `requires_bootloader` floor implies.
fn transfer_uses_header(
    metadata: &DfuMetadata,
    actual: Option<&semver::Version>,
) -> Result<bool, DfuError> {
    let actual_header = actual.is_some_and(|v| uses_header(metadata.component, v));
    let stage2 = matches!(
        metadata.component,
        DfuComponent::Lite1Bootloader
            | DfuComponent::Lite1SecureBootloader
            | DfuComponent::LegacyAtsliteBootloader
    );
    let target_header = stage2 || uses_header(metadata.component, &metadata.requires_bootloader);
    if !stage2 && actual_header != target_header {
        return Err(DfuError::IncompatibleDfuComponent);
    }
    Ok(actual_header)
}

/// Whether a bootloader `version` expects integrity-header images for `component`.
fn uses_header(component: DfuComponent, version: &semver::Version) -> bool {
    let floor = match component {
        // Marker and provisioned dongle bootloaders use integrity headers from 1.0.0.
        DfuComponent::MarkerApp | DfuComponent::DongleApp => semver::Version::new(1, 0, 0),
        // ATS Lite (both boards): the first stage2 of the header format.
        _ => semver::Version::new(0, 0, 6),
    };
    *version >= floor
}

/// The bootloader is not (yet) enumerated in DFU mode.
struct NotInDfuMode;

/// Whether the device with `uuid` currently shows its DFU-mode interface (protocol 0x02,
/// not the application's runtime 0x01).
fn is_in_dfu_mode(uuid: [u8; 6], vid: u16, pid: u16) -> bool {
    let Ok(info) = find_bootloader_by_uuid(&uuid, vid, pid) else {
        return false;
    };
    tracing::debug!("wait_for_dfu_device: found device, checking DFU mode");
    let Ok(device) = info.open().wait() else {
        return false;
    };
    let Ok(interface_num) = find_dfu_interface(&device) else {
        return false;
    };
    for config in device.configurations() {
        for interface in config.interfaces() {
            if interface.interface_number() != interface_num {
                continue;
            }
            for alt in interface.alt_settings() {
                tracing::debug!(
                    "wait_for_dfu_device: alt {} class={:02x} subclass={:02x} protocol={:02x}",
                    alt.alternate_setting(),
                    alt.class(),
                    alt.subclass(),
                    alt.protocol()
                );
                if alt.class() == DFU_CLASS
                    && alt.subclass() == DFU_SUBCLASS
                    && alt.protocol() == DFU_PROTOCOL_DFU_MODE
                {
                    tracing::debug!("wait_for_dfu_device: device is in DFU mode!");
                    return true;
                }
            }
        }
    }
    false
}

/// Polls every 100 ms until the device with `uuid` shows its DFU-mode interface (protocol
/// 0x02, not the application's runtime 0x01).
///
/// # Errors
/// Returns [`DfuError::DeviceNotFound`] once `timeout` has passed without the
/// device exposing its DFU-mode interface.
pub async fn wait_for_dfu_device(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    timeout: Duration,
) -> Result<(), DfuError> {
    tracing::debug!(
        "wait_for_dfu_device: starting poll for {:04x}:{:04x}",
        vid,
        pid
    );

    let poll = (|| async {
        if is_in_dfu_mode(*uuid, vid, pid) {
            Ok(())
        } else {
            Err(NotInDfuMode)
        }
    })
    .retry(
        ConstantBuilder::default()
            .with_delay(Duration::from_millis(100))
            .without_max_times(),
    );
    if let Ok(Ok(())) = tokio::time::timeout(timeout, poll).await {
        Ok(())
    } else {
        tracing::debug!("wait_for_dfu_device: timeout after {timeout:?}");
        Err(DfuError::DeviceNotFound)
    }
}

/// Updates a device that runs its application.
///
/// Detaches it into DFU mode, waits up to 10 seconds for bootloader enumeration, flashes
/// the exposed slot, then lets it reset into the new firmware.
/// `actual_bootloader` (`None` means raw) is checked against `metadata` before detach.
///
/// # Errors
/// Returns [`DfuError`] if detach, DFU enumeration, slot selection, or flashing
/// fails.
pub async fn update_firmware(
    uuid: &[u8; 6],
    vid: u16,
    pid: u16,
    firmware: &[u8],
    metadata: &DfuMetadata,
    actual_bootloader: Option<&semver::Version>,
) -> Result<(), DfuError> {
    transfer_uses_header(metadata, actual_bootloader)?;

    tracing::info!("Starting firmware update for {:04x}:{:04x}", vid, pid);
    tracing::info!("Sending DFU detach...");
    send_dfu_detach(uuid, vid, pid).await?;

    tracing::info!("Waiting for device to enter DFU mode...");
    wait_for_dfu_device(uuid, vid, pid, Duration::from_secs(10)).await?;

    // The bootloader only identifies itself while it is the thing enumerating,
    // so this is the one point in the update where its release is readable.
    match read_bootloader_release_for_device(uuid, vid, pid).await {
        Ok(release) => tracing::info!("Bootloader reports {:?}", release),
        Err(e) => tracing::warn!("Could not read the bootloader release: {e}"),
    }

    let (slot_name, _slot_file, alt) = determine_target_slot_for_device(uuid, vid, pid)?;
    tracing::info!("Target slot: {} (alt {})", slot_name, alt);

    tracing::info!("Flashing firmware...");
    flash_firmware(uuid, vid, pid, slot_name, alt, firmware, metadata).await?;

    tracing::info!("Firmware update complete!");
    Ok(())
}

#[cfg(test)]
mod hardware_tests;

#[cfg(test)]
mod legacy_hardware_tests;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    /// The net core `0.0.n`, the identity a net core that only knows a legacy counter reports.
    fn nc(n: u64) -> semver::Version {
        semver::Version::new(0, 0, n)
    }

    fn plan(running: u64, published: Option<u64>, requires: u64) -> Result<bool, NetCoreTooOld> {
        plan_netcore(&nc(running), published.map(nc).as_ref(), &nc(requires))
    }

    fn steps(
        running: u64,
        published: Option<u64>,
        requires: u64,
    ) -> Result<Vec<UpdateStep>, NetCoreTooOld> {
        plan_update_steps(&nc(running), published.map(nc).as_ref(), &nc(requires))
    }

    #[test]
    fn header_format_starts_at_the_device_family_floor() {
        use DfuComponent::{DongleApp, LegacyAtsliteApp, Lite1App, MarkerApp};
        let v = |version| semver::Version::parse(version).expect("valid version");
        assert!(!uses_header(Lite1App, &v("0.0.5")));
        assert!(uses_header(Lite1App, &v("0.0.6")));
        assert!(!uses_header(LegacyAtsliteApp, &v("0.0.5")));
        assert!(uses_header(LegacyAtsliteApp, &v("0.0.6")));
        assert!(!uses_header(MarkerApp, &v("0.9.0")));
        assert!(uses_header(MarkerApp, &v("1.0.0")));
        assert!(uses_header(DongleApp, &v("1.0.0")));
    }

    #[test]
    fn transfer_header_treats_missing_version_as_raw_and_stage2_follows_running_bootloader() {
        use DfuComponent::LegacyAtsliteBootloader;
        let v = |version| semver::Version::parse(version).expect("valid version");
        let raw_app = DfuMetadata {
            component: DfuComponent::LegacyAtsliteApp,
            requires_bootloader: v("0.0.0"),
        };
        assert!(!transfer_uses_header(&raw_app, None).unwrap());
        let stage2 = DfuMetadata {
            component: LegacyAtsliteBootloader,
            requires_bootloader: v("0.0.6"),
        };
        assert!(!transfer_uses_header(&stage2, Some(&v("0.0.5"))).unwrap());
        assert!(transfer_uses_header(&stage2, Some(&v("0.0.6"))).unwrap());
        let headed_app = DfuMetadata {
            component: DfuComponent::LegacyAtsliteApp,
            requires_bootloader: v("0.0.6"),
        };
        assert!(matches!(
            transfer_uses_header(&headed_app, Some(&v("0.0.5"))),
            Err(DfuError::IncompatibleDfuComponent)
        ));
    }
    #[test]
    fn test_version_newer() {
        assert!(version_newer([0, 1, 0], [0, 1, 1]));
        assert!(version_newer([0, 1, 0], [0, 2, 0]));
        assert!(version_newer([0, 1, 0], [1, 0, 0]));
        assert!(!version_newer([0, 1, 1], [0, 1, 0]));
        assert!(!version_newer([0, 1, 0], [0, 1, 0]));
    }

    #[test]
    fn parses_only_well_formed_versions() {
        assert_eq!(parse_version("0.2.0"), Some([0, 2, 0]));
        assert_eq!(parse_version("1.20.300"), Some([1, 20, 300]));
        assert_eq!(
            parse_version("1.2.3-nightly.20261111.t201500.gabcdef012345"),
            Some([1, 2, 3])
        );
        assert_eq!(
            parse_version("4294967295.4294967295.4294967295"),
            Some([u32::MAX; 3])
        );
        assert_eq!(parse_version("4294967296.0.0"), None);
        assert_eq!(parse_version("0.4294967296.0"), None);
        assert_eq!(parse_version("0.0.4294967296"), None);
        assert_eq!(parse_version("0.2"), None);
        assert_eq!(parse_version("0.2.0.1"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("0.2.x"), None);
    }

    #[test]
    fn nightly_comparison_uses_semver_precedence() {
        let nightly = FirmwareEntry {
            version: "1.2.4-nightly.20261111.t201500.gabcdef".into(),
            requires_bootloader: semver::Version::new(0, 0, 0),
            requires_netcore: semver::Version::new(0, 0, 0),
            min_desktop: "0.0.0".into(),
            files: HashMap::new(),
            released: None,
        };
        assert!(is_worth_installing(&nightly, [1, 2, 3], None));
        assert!(!is_worth_installing(&nightly, [1, 2, 4], None));
    }
    #[test]
    fn legacy_bootloader_marker_maps_only_reserved_counters() {
        for counter in 1..=5 {
            assert_eq!(
                legacy_bootloader_semver(0xF000 | counter),
                Some(semver::Version::new(0, 0, u64::from(counter)))
            );
        }
        assert_eq!(legacy_bootloader_semver(0xF000), None);
        assert_eq!(legacy_bootloader_semver(0xF006), None);
    }

    #[test]
    fn bootloader_plan_uses_semver_precedence_without_downgrade() {
        let v = |v| semver::Version::parse(v).unwrap();
        let published = v("1.2.0");
        assert_eq!(
            plan_bootloader(None, Some(&published), &v("0.0.0")),
            Ok(true)
        );
        assert_eq!(
            plan_bootloader(Some(&v("1.1.9")), Some(&published), &v("0.0.0")),
            Ok(true)
        );
        assert_eq!(
            plan_bootloader(Some(&v("1.2.0")), Some(&published), &v("0.0.0")),
            Ok(false)
        );
        assert_eq!(
            plan_bootloader(Some(&v("2.0.0")), Some(&published), &v("0.0.0")),
            Ok(false)
        );
        assert_eq!(plan_bootloader(None, None, &v("0.0.0")), Ok(false));
        assert_eq!(
            plan_bootloader(Some(&v("1.2.0-alpha.1")), None, &v("1.2.0")),
            Err(BootloaderTooOld {
                required: v("1.2.0")
            })
        );
        assert_eq!(
            plan_bootloader(
                Some(&v("1.2.0+build.1")),
                Some(&v("1.2.0+build.2")),
                &v("1.2.0+floor")
            ),
            Ok(false)
        );
    }

    #[test]
    fn bootloader_readback_requires_exact_semver() {
        let expected = semver::Version::parse("1.2.0").unwrap();
        assert!(bootloader_took_update(Some(&expected), &expected));
        assert!(!bootloader_took_update(None, &expected));
        assert!(!bootloader_took_update(
            Some(&semver::Version::parse("1.2.1").unwrap()),
            &expected,
        ));
    }

    #[test]
    fn netcore_plan_follows_published_release() {
        // Unknown always updates once something is published.
        assert_eq!(plan(0, Some(1), 0), Ok(true));
        assert_eq!(plan(1, Some(2), 0), Ok(true));
        // Current, newer, or nothing published: leave it alone.
        assert_eq!(plan(2, Some(2), 0), Ok(false));
        assert_eq!(plan(3, Some(2), 0), Ok(false));
        assert_eq!(plan(0, None, 0), Ok(false));
        assert_eq!(plan(5, None, 0), Ok(false));
    }

    #[test]
    fn netcore_requirement_is_judged_against_the_running_release() {
        // Running at the floor (boundary) or above it.
        assert_eq!(plan(2, None, 2), Ok(false));
        assert_eq!(plan(2, Some(3), 2), Ok(true));
        assert_eq!(plan(4, Some(3), 2), Ok(false));
        // Running below it.
        assert_eq!(plan(1, None, 2), Err(NetCoreTooOld { required: nc(2) }));
        assert_eq!(plan(0, None, 1), Err(NetCoreTooOld { required: nc(1) }));
        // The published release never satisfies the entry's own floor.
        assert_eq!(plan(0, Some(2), 2), Err(NetCoreTooOld { required: nc(2) }));
        assert_eq!(plan(1, Some(3), 2), Err(NetCoreTooOld { required: nc(2) }));
        assert_eq!(plan(1, Some(1), 2), Err(NetCoreTooOld { required: nc(2) }));
        // Unknown (0) never satisfies a floor above 0, and always satisfies 0.
        assert_eq!(plan(0, Some(5), 1), Err(NetCoreTooOld { required: nc(1) }));
        assert_eq!(plan(0, Some(5), 0), Ok(true));
    }

    #[test]
    fn only_the_published_netcore_counts_as_written() {
        assert!(netcore_took_update(&nc(2), &nc(2)));
        assert!(!netcore_took_update(&nc(1), &nc(2)));
        assert!(!netcore_took_update(&nc(3), &nc(2)));
        assert!(!netcore_took_update(&nc(0), &nc(2)));
    }

    #[test]
    fn net_core_is_written_before_the_application_and_read_back_after_it() {
        use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
        let flash = Ok(vec![FlashNetCore, WriteApplication, VerifyNetCore]);
        // Superseded, and unknown (0), both replace the net core.
        assert_eq!(steps(1, Some(2), 0), flash);
        assert_eq!(steps(0, Some(2), 0), flash);
    }

    #[test]
    fn current_or_unpublished_net_core_leaves_only_the_application() {
        use UpdateStep::WriteApplication;
        assert_eq!(steps(2, Some(2), 0), Ok(vec![WriteApplication]));
        assert_eq!(steps(3, Some(2), 0), Ok(vec![WriteApplication]));
        assert_eq!(steps(0, None, 0), Ok(vec![WriteApplication]));
    }

    #[test]
    fn net_core_floor_refuses_before_any_step_runs() {
        use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
        // Already at the floor, with and without a newer net core to write.
        assert_eq!(steps(3, None, 3), Ok(vec![WriteApplication]));
        assert_eq!(
            steps(2, Some(3), 2),
            Ok(vec![FlashNetCore, WriteApplication, VerifyNetCore])
        );
        // Flashing the published release does not reach the floor.
        assert_eq!(steps(1, Some(3), 3), Err(NetCoreTooOld { required: nc(3) }));
        assert_eq!(steps(1, Some(2), 3), Err(NetCoreTooOld { required: nc(3) }));
        // An unknown net core never meets a floor on its own.
        assert_eq!(steps(0, None, 1), Err(NetCoreTooOld { required: nc(1) }));
        assert_eq!(steps(0, Some(1), 1), Err(NetCoreTooOld { required: nc(1) }));
    }

    #[test]
    fn bootloader_requirement_is_a_semver_floor() {
        let v = |v| semver::Version::parse(v).unwrap();
        assert_eq!(
            plan_bootloader(None, Some(&v("1.2.0")), &v("1.2.0")),
            Ok(true)
        );
        assert_eq!(
            plan_bootloader(Some(&v("1.2.0")), None, &v("1.2.0")),
            Ok(false)
        );
        assert_eq!(
            plan_bootloader(Some(&v("1.1.9")), Some(&v("1.1.9")), &v("1.2.0")),
            Err(BootloaderTooOld {
                required: v("1.2.0")
            })
        );
        assert_eq!(plan_bootloader(None, None, &v("0.0.0")), Ok(false));
    }

    fn manifest_with(entries: &[(&str, &str)]) -> FirmwareManifest {
        let firmwares: Vec<_> = entries
            .iter()
            .map(|(version, min_desktop)| {
                serde_json::json!({
                    "version": version,
                    "requires_bootloader": "0.0.0",
                    "requires_netcore": "0.0.0",
                    "min_desktop": min_desktop,
                    "files": {},
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "version": 2,
            "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": firmwares } },
        }))
        .unwrap()
    }

    fn selected(offer: FirmwareOffer<'_>) -> (Option<&str>, Option<&str>) {
        (
            offer.offered.map(|e| e.version.as_str()),
            offer.held_back.map(|e| e.version.as_str()),
        )
    }

    #[test]
    fn firmware_needing_a_newer_desktop_is_held_back() {
        let manifest = manifest_with(&[("0.3.0", "0.8.0"), ("0.2.0", "0.6.0"), ("0.1.0", "0.6.0")]);
        // Below the newest entry's floor: offer the next one, mention the newest.
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "atslite1",
                &semver::Version::new(0, 7, 1),
                &nc(0)
            )),
            (Some("0.2.0"), Some("0.3.0"))
        );
        // Exactly at the floor counts as meeting it.
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "atslite1",
                &semver::Version::new(0, 8, 0),
                &nc(0)
            )),
            (Some("0.3.0"), None)
        );
        // Older than every floor: nothing installable, but say what exists.
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "atslite1",
                &semver::Version::new(0, 5, 0),
                &nc(0)
            )),
            (None, Some("0.3.0"))
        );
        // Unknown device.
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "nope",
                &semver::Version::new(9, 9, 9),
                &nc(0)
            )),
            (None, None)
        );
    }

    #[test]
    fn unit_below_oldest_updatable_bootloader_is_offered_nothing() {
        let mut manifest = manifest_with(&[("2.0.0", "0.1.0"), ("1.9.0", "0.1.0")]);
        let device = manifest.devices.get_mut("atslite1").unwrap();
        device.oldest_updatable_bootloader = semver::Version::new(0, 0, 6);
        device.firmwares[0].requires_bootloader = semver::Version::new(0, 0, 6);
        let actual = semver::Version::new(0, 0, 5);
        let offer = select_firmware_with_bootloader(
            &manifest,
            "atslite1",
            &semver::Version::new(9, 0, 0),
            &nc(0),
            Some(&actual),
        );
        assert_eq!(offer.offered.map(|entry| entry.version.as_str()), None);
        assert_eq!(
            offer.format_blocked.map(|entry| entry.version.as_str()),
            Some("2.0.0")
        );
    }
    #[test]
    fn nightly_desktop_is_below_matching_stable_firmware_floor() {
        let manifest = manifest_with(&[("0.3.0", "0.7.6")]);
        let nightly = semver::Version::parse("0.7.6-nightly.20260619.t020000.gabcdef").unwrap();
        assert_eq!(
            selected(select_firmware(&manifest, "atslite1", &nightly, &nc(0))),
            (None, Some("0.3.0"))
        );
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "atslite1",
                &semver::Version::new(0, 7, 6),
                &nc(0)
            )),
            (Some("0.3.0"), None)
        );
    }

    /// Entries are `(version, requires_netcore, net core carried)`, newest first,
    /// all installable by any desktop. Net cores are `0.0.n`, see [`nc`].
    fn netcore_manifest(entries: &[(&str, u64, Option<u64>)]) -> FirmwareManifest {
        let firmwares: Vec<_> = entries
            .iter()
            .map(|(version, requires, carries)| {
                let files = match carries {
                    Some(carried) => serde_json::json!({
                        "net-core": { "sha256": "00", "size": 1, "version": nc(*carried) },
                    }),
                    None => serde_json::json!({}),
                };
                serde_json::json!({
                    "version": version,
                    "requires_bootloader": "0.0.0",
                    "requires_netcore": nc(*requires),
                    "min_desktop": "0.6.0",
                    "files": files,
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "version": 2,
            "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": firmwares } },
        }))
        .unwrap()
    }

    fn netcore_selected(manifest: &FirmwareManifest, running: u64) -> (Option<&str>, Option<&str>) {
        let offer = select_firmware(
            manifest,
            "atslite1",
            &semver::Version::new(1, 0, 0),
            &nc(running),
        );
        (
            offer.offered.map(|e| e.version.as_str()),
            offer.net_core_blocked.map(|e| e.version.as_str()),
        )
    }

    #[test]
    fn net_core_bump_ships_through_a_bridge_entry() {
        let manifest = netcore_manifest(&[
            ("0.3.0", 2, Some(2)),
            ("0.2.1", 0, Some(2)),
            ("0.2.0", 0, Some(1)),
        ]);
        // Units below the new net core reach the bridge, and are told why not 0.3.0.
        for running in [0, 1] {
            assert_eq!(
                netcore_selected(&manifest, running),
                (Some("0.2.1"), Some("0.3.0")),
                "running {running}"
            );
        }
        // Once the bridge has run, the later entry opens up.
        assert_eq!(netcore_selected(&manifest, 2), (Some("0.3.0"), None));
        assert_eq!(netcore_selected(&manifest, 3), (Some("0.3.0"), None));
    }

    #[test]
    fn an_entry_never_satisfies_its_own_net_core_floor() {
        // The only entry carries the release it requires, so a unit below it has no path.
        let manifest = netcore_manifest(&[("0.3.0", 2, Some(2))]);
        assert_eq!(netcore_selected(&manifest, 1), (None, Some("0.3.0")));
        assert_eq!(netcore_selected(&manifest, 2), (Some("0.3.0"), None));
    }

    #[test]
    fn unknown_net_core_never_meets_a_floor_above_zero() {
        let manifest = netcore_manifest(&[("0.2.0", 1, Some(1)), ("0.1.0", 0, None)]);
        assert_eq!(
            netcore_selected(&manifest, 0),
            (Some("0.1.0"), Some("0.2.0"))
        );
        // Boundary: exactly the floor is enough.
        assert_eq!(netcore_selected(&manifest, 1), (Some("0.2.0"), None));
    }

    #[test]
    fn desktop_hold_takes_precedence_over_the_net_core_floor() {
        let mut manifest = netcore_manifest(&[("0.2.0", 1, Some(1)), ("0.1.0", 0, None)]);
        manifest.devices.get_mut("atslite1").unwrap().firmwares[0].min_desktop = "9.0.0".into();
        let offer = select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(1, 0, 0),
            &nc(0),
        );
        assert_eq!(offer.offered.map(|e| e.version.as_str()), Some("0.1.0"));
        assert_eq!(offer.held_back.map(|e| e.version.as_str()), Some("0.2.0"));
        assert!(offer.net_core_blocked.is_none());
    }

    /// Walks a unit up through a manifest the way the desktop does and returns the version
    /// the unit ends on.
    ///
    /// Each step takes the newest entry the unit's running net core allows, skips it unless
    /// installing it is worth a click, and lets the write raise the net core to the release
    /// that entry carries. The `min_desktop` axis is separate, so the desktop here is always
    /// new enough.
    fn walk(
        manifest: &FirmwareManifest,
        device: &str,
        mut app: [u32; 3],
        mut running: u64,
    ) -> [u32; 3] {
        for _ in 0..=2 * manifest.devices[device].firmwares.len() {
            let Some(entry) = select_firmware(
                manifest,
                device,
                &semver::Version::new(u64::MAX, u64::MAX, u64::MAX),
                &nc(running),
            )
            .offered
            else {
                break;
            };
            if !is_worth_installing(entry, app, Some(&nc(running))) {
                break;
            }
            app = entry.version_parts().unwrap();
            if let Some(carried) = entry.files.get("net-core").and_then(|f| f.version.as_ref()) {
                running = running.max(carried.patch);
            }
        }
        app
    }

    /// A floor is only real if units can reach it. Selection is greedy, so an
    /// entry that carries a net core is useless as a bridge when a newer entry
    /// is installable without it: units take the newer one and never pick it up.
    /// Checking that older entries carry a release is not enough. Walk every
    /// starting point a unit can have and require it to arrive at the newest.
    fn unreachable_starts(manifest: &FirmwareManifest) -> Vec<String> {
        let mut stuck = Vec::new();
        for (device, entries) in &manifest.devices {
            let newest = entries.firmwares[0].version_parts().unwrap();
            let mut starts = vec![([0, 0, 0], 0u64)];
            for entry in &entries.firmwares {
                if let (Some(version), Some(release)) = (
                    entry.version_parts(),
                    entry
                        .files
                        .get("net-core")
                        .and_then(|f| f.version.as_ref())
                        .map(|version| version.patch),
                ) {
                    // A unit that took the application but whose net-core copy
                    // failed sits at this version with any lower release.
                    for running in 0..=release {
                        starts.push((version, running));
                    }
                }
            }
            for (app, running) in starts {
                let ends = walk(manifest, device, app, running);
                if ends != newest {
                    stuck.push(format!(
                        "{device}: a unit at {app:?} with net core {running} ends on {ends:?}, not {newest:?}"
                    ));
                }
            }
        }
        stuck
    }

    #[test]
    fn a_proper_bridge_reaches_the_newest_entry_from_every_start() {
        let manifest = netcore_manifest(&[
            ("0.3.0", 2, Some(2)),
            ("0.2.1", 0, Some(2)),
            ("0.2.0", 0, Some(1)),
        ]);
        assert_eq!(unreachable_starts(&manifest), Vec::<String>::new());
    }

    /// The bridge below is older than an entry that needs no net core, so units
    /// pick the newer one, never receive the release, and cannot take 0.3.0.
    #[test]
    fn a_bridge_that_a_newer_entry_overtakes_leaves_units_stranded() {
        let manifest = netcore_manifest(&[
            ("0.3.0", 1, None),
            ("0.2.0", 0, None),
            ("0.1.0", 0, Some(1)),
        ]);
        assert_eq!(walk(&manifest, "atslite1", [0, 0, 0], 0), [0, 2, 0]);
        assert_ne!(unreachable_starts(&manifest), Vec::<String>::new());
    }

    /// The application write went through but the net-core copy did not, so the
    /// unit sits on the bridge with a stale net core, below the next floor. The
    /// only way forward is to install the bridge again.
    #[test]
    fn a_failed_net_core_copy_is_repaired_by_reinstalling_the_same_version() {
        let manifest = netcore_manifest(&[
            ("0.3.0", 2, Some(2)),
            ("0.2.1", 0, Some(2)),
            ("0.2.0", 0, Some(1)),
        ]);
        assert_eq!(walk(&manifest, "atslite1", [0, 2, 1], 1), [0, 3, 0]);
        assert_eq!(walk(&manifest, "atslite1", [0, 2, 1], 0), [0, 3, 0]);
    }

    #[test]
    fn a_net_core_reading_only_counts_once_it_has_settled() {
        // A 0 is a real answer once settled, and "not answered yet" before.
        let unknown = FirmwareVersion::default();
        let two: FirmwareVersion = "0.0.2".parse().unwrap();
        assert_eq!(known_netcore_version(true, unknown), Some(nc(0)));
        assert_eq!(known_netcore_version(true, two), Some(nc(2)));
        assert_eq!(known_netcore_version(false, unknown), None);
        assert_eq!(known_netcore_version(false, two), None);
    }

    fn nc_text(version: &str) -> semver::Version {
        version.parse().expect("valid version")
    }

    #[test]
    fn net_core_zero_zero_three_is_offered_the_manifest_zero_one_zero_and_confirmed_only_by_it() {
        let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
            "version": 2,
            "devices": { "atslite1": { "oldest_updatable_bootloader": "0.0.0", "firmwares": [{
                "version": "0.4.0",
                "requires_bootloader": "0.0.0",
                "requires_netcore": "0.0.0",
                "min_desktop": "0.6.0",
                "files": { "net-core": { "sha256": "00", "size": 1, "version": "0.1.0" } },
            }] } },
        }))
        .unwrap();
        let entry = &manifest.devices["atslite1"].firmwares[0];
        let running = known_netcore_version(true, "0.0.3".parse().unwrap()).unwrap();
        let carried = entry.files["net-core"].version.as_ref().unwrap();

        let offer = select_firmware(
            &manifest,
            "atslite1",
            &semver::Version::new(1, 0, 0),
            &running,
        );
        assert_eq!(offer.offered.map(|e| e.version.as_str()), Some("0.4.0"));
        // Same application, behind net core: still worth installing as a repair.
        assert!(is_worth_installing(entry, [0, 4, 0], Some(&running)));
        assert_eq!(
            plan_update_steps(&running, Some(carried), &entry.requires_netcore),
            Ok(vec![
                UpdateStep::FlashNetCore,
                UpdateStep::WriteApplication,
                UpdateStep::VerifyNetCore,
            ])
        );
        for (reported, confirmed) in [
            ("0.1.0", true),
            ("0.0.3", false),
            ("0.1.1", false),
            ("0.1.0-dev", false),
            ("0.1.0-nightly.20261111.t201500.gabcdef012345", false),
        ] {
            let now = firmware_semver(reported.parse().unwrap()).unwrap();
            assert_eq!(netcore_took_update(&now, carried), confirmed, "{reported}");
        }
        // A net core already at the manifest identity has nothing to write.
        assert!(!is_worth_installing(entry, [0, 4, 0], Some(carried)));
    }

    #[test]
    fn net_core_floors_use_full_identities_and_zero_is_no_floor() {
        let release = nc_text("0.1.0");
        let dev = nc_text("0.1.0-dev+gabcdef012345");
        assert_eq!(plan_netcore(&release, None, &release), Ok(false));
        assert_eq!(
            plan_netcore(&dev, None, &release),
            Err(NetCoreTooOld {
                required: release.clone()
            })
        );
        // A dev net core is replaced by the release of the same numbers.
        assert_eq!(
            plan_netcore(&dev, Some(&release), &nc_text("0.0.0")),
            Ok(true)
        );
        // Even an unknown reading (`0.0.0`) and a prerelease of it meet "no floor".
        assert_eq!(
            plan_netcore(&nc_text("0.0.0-dev"), None, &nc_text("0.0.0")),
            Ok(false)
        );
    }

    #[test]
    fn the_same_version_is_only_offered_as_a_repair() {
        let manifest = netcore_manifest(&[("0.2.1", 0, Some(2)), ("0.2.0", 0, None)]);
        let bridge = &manifest.devices["atslite1"].firmwares[0];
        let plain = &manifest.devices["atslite1"].firmwares[1];
        // Net core behind what the entry carries: repair.
        assert!(is_worth_installing(bridge, [0, 2, 1], Some(&nc(1))));
        assert!(is_worth_installing(bridge, [0, 2, 1], Some(&nc(0))));
        // Net core already there or ahead: nothing to do.
        assert!(!is_worth_installing(bridge, [0, 2, 1], Some(&nc(2))));
        assert!(!is_worth_installing(bridge, [0, 2, 1], Some(&nc(3))));
        // A net core that cannot be read (Bluetooth only) is not evidence of a failed copy.
        assert!(!is_worth_installing(bridge, [0, 2, 1], None));
        // An entry that carries no net core never repairs anything.
        assert!(!is_worth_installing(plain, [0, 2, 0], Some(&nc(0))));
        // Newer always counts, readable net core or not. Older never does.
        assert!(is_worth_installing(bridge, [0, 2, 0], Some(&nc(2))));
        assert!(is_worth_installing(bridge, [0, 2, 0], None));
        assert!(!is_worth_installing(plain, [0, 2, 1], Some(&nc(0))));
    }

    #[test]
    fn unreadable_min_desktop_is_never_offered() {
        let manifest = manifest_with(&[("0.2.0", "soon"), ("0.1.0", "0.6.0")]);
        assert_eq!(
            selected(select_firmware(
                &manifest,
                "atslite1",
                &semver::Version::new(1, 0, 0),
                &nc(0)
            )),
            (Some("0.1.0"), Some("0.2.0"))
        );
    }

    #[test]
    fn single_bank_label_never_selects_a_dual_bank_image() {
        for (descriptor, slot, matches) in [
            ("APP", "APP", true),
            ("APP_A", "APP", false),
            ("APP_B", "APP", false),
            ("@APP/0x11000", "APP", true),
            ("APP_A", "APP_A", true),
            ("APP_B", "APP_A", false),
            ("BOOTLOADER 1", "BOOTLOADER", true),
        ] {
            assert_eq!(
                slot_label_matches(descriptor, slot),
                matches,
                "{descriptor:?} {slot:?}"
            );
        }
    }

    #[test]
    fn application_layout_rejects_missing_mixed_and_single_core_auxiliary_images() {
        for (names, required_netcore, expected) in [
            (vec![], 0, None),
            (vec!["app"], 0, Some(vec!["app"])),
            (vec!["app-a"], 0, None),
            (vec!["app-b"], 0, None),
            (vec!["app-a", "app-b"], 0, Some(vec!["app-a", "app-b"])),
            (vec!["app", "app-a"], 0, None),
            (vec!["app", "app-b"], 0, None),
            (vec!["app", "app-a", "app-b"], 0, None),
            (vec!["app", "net-core"], 0, None),
            (vec!["app", "stage2-bootloader"], 0, None),
            (vec!["app"], 1, None),
        ] {
            let mut entry = FirmwareEntry {
                version: "0.1.0".into(),
                requires_bootloader: semver::Version::new(0, 0, 1),
                requires_netcore: nc(required_netcore),
                min_desktop: "0.7.3".into(),
                files: HashMap::new(),
                released: None,
            };
            for name in &names {
                entry.files.insert(
                    (*name).into(),
                    FileEntry {
                        sha256: "unused".into(),
                        size: 1,
                        version: None,
                    },
                );
            }
            assert_eq!(
                entry
                    .application_files()
                    .map(|files| files.map(|(name, _)| name).collect::<Vec<_>>()),
                expected,
                "{names:?} requires_netcore={required_netcore}",
            );
        }
    }

    #[test]
    fn only_a_dfu_status_error_reads_as_a_refused_staging_write() {
        use dfu_core::{Error as Core, Status};
        let dfu = |error| DfuError::Dfu(dfu_nusb::Error::Dfu(error));
        assert!(dfu(Core::StatusError(Status::ErrWrite)).is_status_refusal());
        assert!(dfu(Core::StateError(dfu_core::State::DfuError)).is_status_refusal());
        let refused_mid_download = Core::InvalidState {
            got: dfu_core::State::DfuError,
            expected: dfu_core::State::DfuDnbusy,
        };
        assert!(dfu(refused_mid_download).is_status_refusal());
        let out_of_step = Core::InvalidState {
            got: dfu_core::State::DfuIdle,
            expected: dfu_core::State::DfuDnbusy,
        };
        assert!(!dfu(out_of_step).is_status_refusal());
        assert!(!dfu(Core::OutOfCapabilities).is_status_refusal());
        assert!(!DfuError::DeviceNotFound.is_status_refusal());
        assert!(!DfuError::Dfu(dfu_nusb::Error::DeviceNotFound).is_status_refusal());
    }

    #[test]
    fn recovery_writes_the_net_core_unless_stage2_reports_the_published_one() {
        use UpdateStep::{FlashNetCore, VerifyNetCore, WriteApplication};
        let with_net_core = vec![FlashNetCore, WriteApplication, VerifyNetCore];
        let published = nc(2);
        for (reported, expected) in [
            (None, &with_net_core),
            (Some(nc(1)), &with_net_core),
            (Some(nc(3)), &with_net_core),
            (Some(nc(2)), &vec![WriteApplication]),
        ] {
            assert_eq!(
                plan_recovery_steps(reported.as_ref(), Some(&published), &nc(0)),
                Ok(expected.clone()),
                "{reported:?}"
            );
        }
        assert_eq!(
            plan_recovery_steps(Some(&nc(1)), None, &nc(0)),
            Ok(vec![WriteApplication])
        );
        assert_eq!(
            plan_recovery_steps(None, Some(&published), &nc(1)),
            Err(NetCoreTooOld { required: nc(1) })
        );
    }
}
