//! Firmware manifest loading and DFU update support.

mod dfu_download;
pub mod dongle;
/// Sends complete application and net-core images over acknowledged OTA transports.
pub mod ota;
pub mod pack;
mod usb_unit;

use std::num::NonZeroU8;
use std::time::Duration;

pub use firmware_image::Component as DfuComponent;
use nusb::MaybeFuture as _;
use odyssey_firmware_manifest::asset_filename;
pub use odyssey_firmware_manifest::{
    DeviceManifest, FileEntry, FirmwareEntry, FirmwareManifest, ReleaseSource,
    installable_by_update,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::{ProductId, USB_VENDOR_ID};
use odyssey_usb::find::{self, DFU_CLASS, DFU_SUBCLASS, UsbDevice, is_dfu_mode};
use odyssey_version::legacy_bootloader_version;
use sha2::{Digest as _, Sha256};
use thiserror::Error;

pub use self::usb_unit::UsbUnit;
use crate::policy;

/// The manifest's device type name for each known (VID, PID).
pub const DEVICE_MAP: &[(u16, u16, &str)] = &[
    (USB_VENDOR_ID, ProductId::AtsLite as u16, "legacy-atslite1"),
    (USB_VENDOR_ID, ProductId::AtsPro as u16, "atslite1"),
    (USB_VENDOR_ID, ProductId::Mux as u16, "dongle"),
    (
        USB_VENDOR_ID,
        ProductId::MarkerBoard as u16,
        "marker-control-board",
    ),
];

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
    manifest > device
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

/// Why firmware that ships with the app can't be read.
///
/// Every failure keeps its concrete source error. Callers tell an incompatible manifest from
/// an incomplete pack by variant, without inspecting the user-facing message.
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

/// The bootloader version of every marker board. Updating it needs SWD, and `cargo xtask
/// firmware` only publishes marker entries that require exactly this version.
pub(crate) const MARKER_BOOTLOADER: semver::Version = semver::Version::new(1, 0, 0);

/// Chooses firmware for a device whose bootloader version isn't at hand.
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
    let bootloader = (device_type == "marker-control-board").then_some(MARKER_BOOTLOADER);
    select_firmware_with_bootloader(
        manifest,
        device_type,
        desktop,
        running_netcore,
        bootloader.as_ref(),
    )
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

/// Whether a device that could be opened is in its bootloader.
fn shows_dfu_mode(device: &nusb::Device) -> bool {
    device.configurations().any(|config| {
        config.interfaces().any(|interface| {
            interface
                .alt_settings()
                .any(|alt| is_dfu_mode(alt.class(), alt.subclass(), alt.protocol()))
        })
    })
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
pub fn find_device_by_uuid(uuid: &[u8; 6], vid: u16, pid: u16) -> Result<UsbDevice, DfuError> {
    let mut candidates = find::list().wait()?;
    candidates.retain(|device| {
        let info = device.info();
        info.vendor_id() == vid && info.product_id() == pid
    });
    if let Some(found) = candidates
        .iter()
        .find(|device| device.uuid().as_ref() == Some(uuid))
    {
        return Ok(found.clone());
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

/// [`UsbUnit::bootloader_release`] of a bootloader that was found already.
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

/// The application cannot run on any bootloader this device will end up with.
#[derive(Debug, PartialEq, Eq, Error)]
#[error("no available bootloader meets required version {required}")]
pub struct BootloaderTooOld {
    pub required: semver::Version,
}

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
#[derive(Debug, PartialEq, Eq, Error)]
#[error(
    "this firmware needs the net core to be running version {required} or newer before it is installed; \
     install the earlier firmware that carries it first"
)]
pub struct NetCoreTooOld {
    pub required: semver::Version,
}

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

#[derive(Debug, Clone)]
pub struct DfuMetadata {
    pub component: DfuComponent,
    pub requires_bootloader: semver::Version,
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

#[cfg(test)]
mod hardware_tests;

#[cfg(test)]
mod legacy_hardware_tests;

#[cfg(test)]
mod tests;
