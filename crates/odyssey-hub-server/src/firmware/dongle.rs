//! Dongle firmware updates over USB: finding dongles, flashing a new application through
//! Odyssey's DFU stage, and setting up a dongle that still runs its factory bootloader
//! (`provision`).

mod nordic;
mod package;
mod provision;

pub use provision::provision_dongle;

#[expect(
    clippy::unreadable_literal,
    reason = "addresses are generated from the firmware memory maps"
)]
mod layout {
    include!(concat!(env!("OUT_DIR"), "/dongle_layout.rs"));
}

use std::time::Duration;

use futures::StreamExt as _;
use odyssey_protocol::ProductId;
use odyssey_usb::find::{self, DONGLE_FACTORY_BOOTLOADER_ID, Kind, UsbDevice, Watch};
use thiserror::Error;

use self::layout::{APP_ORIGIN, APPLICATION_SIZE, RAM_END, RAM_ORIGIN};
use super::{FirmwareEntry, FirmwareSourceError};

const BOOTLOADER_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// A dongle's full USB serial and physical port, in application or recovery mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DongleTarget {
    pub id: String,
    pub in_bootloader: bool,
    pub factory_bootloader: bool,
    bus: String,
    ports: Vec<u8>,
}

impl DongleTarget {
    pub fn same_port(&self, other: &Self) -> bool {
        self.bus == other.bus && self.ports == other.ports
    }

    fn from_device(device: &UsbDevice) -> Option<Self> {
        let info = device.info();
        let id = info.serial_number().filter(|id| !id.is_empty())?;
        if device.product() != ProductId::Mux || info.port_chain().is_empty() {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            in_bootloader: device.kind() == Kind::Bootloader,
            factory_bootloader: info.product_id() == DONGLE_FACTORY_BOOTLOADER_ID,
            bus: info.bus_id().to_owned(),
            ports: info.port_chain().to_vec(),
        })
    }

    async fn device(&self) -> Result<UsbDevice, DongleUpdateError> {
        find::list()
            .await?
            .into_iter()
            .find(|device| {
                Self::from_device(device).is_some_and(|found| {
                    found.same_port(self) && found.id.eq_ignore_ascii_case(&self.id)
                })
            })
            .ok_or(DongleUpdateError::IdentityChanged)
    }
}

#[derive(Clone, Copy, Debug)]
pub enum DongleUpdateProgress {
    Downloading,
    WaitingForBootloader,
    Flashing {
        written: usize,
        total: usize,
    },
    Reconnecting,
    /// The bridge is installed. The user presses the dongle's pinhole button to enter factory
    /// DFU again.
    WaitingForButton,
    /// The factory bootloader is installing Odyssey's update stage.
    InstallingBootloader,
}

#[derive(Debug, Error)]
pub enum DongleUpdateError {
    #[error(transparent)]
    Source(#[from] FirmwareSourceError),
    #[error("USB enumeration failed: {0}")]
    Usb(#[from] nusb::Error),
    #[error(transparent)]
    Dfu(#[from] super::DfuError),
    #[error("Invalid dongle firmware: {0}")]
    InvalidPackage(&'static str),
    #[error("Press the dongle's pinhole button, then choose Set up dongle before updating")]
    ProvisioningRequired,
    #[error("Dongle did not enter update mode within 30 seconds")]
    BootloaderTimeout,
    #[error(
        "Dongle did not reconnect after flashing. Choose Recover dongle if available. Otherwise press its pinhole button and choose Set up dongle."
    )]
    ReconnectTimeout,
    #[error("The selected dongle disappeared or its identity changed; update stopped")]
    IdentityChanged,
    #[error("No unique factory DFU serial port was found on the selected USB port")]
    SerialPortUnavailable,
    #[error("Enter factory DFU using the dongle's pinhole button before provisioning")]
    FactoryBootloaderRequired,
    #[error(
        "The dongle did not return to factory DFU; press its pinhole button and retry provisioning"
    )]
    FactoryBootloaderTimeout,
    #[error(transparent)]
    Transport(#[from] nordic::Error),
    #[error("Invalid Nordic firmware ZIP: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Invalid Nordic firmware ZIP manifest: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Cannot read Nordic firmware ZIP: {0}")]
    Io(#[from] std::io::Error),
    #[error("The dongle provisioning worker stopped: {0}")]
    Worker(#[from] tokio::task::JoinError),
}

/// Enumerates application, Odyssey DFU, and factory provisioning targets.
///
/// # Errors
/// Returns [`DongleUpdateError::Usb`] if enumeration fails.
pub async fn connected_targets() -> Result<Vec<DongleTarget>, DongleUpdateError> {
    Ok(find::list()
        .await?
        .iter()
        .filter_map(DongleTarget::from_device)
        .collect())
}

/// Waits until the USB port of `target` has a dongle that `matches_mode`, which can be another
/// dongle than before.
async fn wait_for_port(
    target: &DongleTarget,
    watch: &mut Watch,
    matches_mode: impl Fn(&DongleTarget) -> bool,
) -> Result<DongleTarget, DongleUpdateError> {
    loop {
        if let Some(found) = connected_targets()
            .await?
            .into_iter()
            .find(|found| found.same_port(target) && matches_mode(found))
        {
            return Ok(found);
        }
        if watch.next().await.is_none() {
            return Err(DongleUpdateError::IdentityChanged);
        }
    }
}

async fn wait_for_mode(
    target: &DongleTarget,
    bootloader: bool,
    timeout: Duration,
) -> Result<DongleTarget, DongleUpdateError> {
    let mut watch = find::watch()?;
    let wait = async {
        let found = wait_for_port(target, &mut watch, |found| {
            found.in_bootloader == bootloader
        })
        .await?;
        if !found.id.eq_ignore_ascii_case(&target.id) {
            return Err(DongleUpdateError::IdentityChanged);
        }
        if bootloader && found.factory_bootloader {
            return Err(DongleUpdateError::ProvisioningRequired);
        }
        Ok(found)
    };
    tokio::time::timeout(timeout, wait)
        .await
        .map_err(|_elapsed| {
            if bootloader {
                DongleUpdateError::BootloaderTimeout
            } else {
                DongleUpdateError::ReconnectTimeout
            }
        })?
}

async fn enter_bootloader(target: &DongleTarget) -> Result<DongleTarget, DongleUpdateError> {
    let found = target.device().await?;
    if found.info().product_id() == DONGLE_FACTORY_BOOTLOADER_ID {
        return Err(DongleUpdateError::ProvisioningRequired);
    }
    if !target.in_bootloader {
        let device = found.info().open().await?;
        let interface = super::find_dfu_interface(&device).map_err(|error| match error {
            super::DfuError::DfuInterfaceNotFound => DongleUpdateError::ProvisioningRequired,
            error => error.into(),
        })?;
        let interface = device.claim_interface(interface).await?;
        // `wait_for_mode` finds out whether an interrupted request got through.
        super::dfu_download::detach(device, interface)
            .await
            .map_err(super::DfuError::from)?;
    }
    wait_for_mode(target, true, BOOTLOADER_TIMEOUT).await
}

/// Downloads a complete application before entering Odyssey DFU on the selected port.
///
/// The caller must confirm the returned full USB serial's firmware version. A dongle in
/// factory DFU needs setup ([`provision_dongle`]) first.
///
/// # Errors
/// Returns [`DongleUpdateError`] for source, image, identity, provisioning, or DFU failures.
pub async fn update_dongle(
    target: DongleTarget,
    entry: FirmwareEntry,
    on_progress: impl Fn(DongleUpdateProgress) + Send + Sync + 'static,
) -> Result<String, DongleUpdateError> {
    if target.factory_bootloader {
        return Err(DongleUpdateError::ProvisioningRequired);
    }
    on_progress(DongleUpdateProgress::Downloading);
    let image = download_application(&entry).await?;
    on_progress(DongleUpdateProgress::WaitingForBootloader);
    let bootloader = enter_bootloader(&target).await?;
    flash_application(&bootloader, &entry, &image, RECONNECT_TIMEOUT, &on_progress).await
}

async fn download_application(entry: &FirmwareEntry) -> Result<Vec<u8>, DongleUpdateError> {
    if entry.version_parts().is_none() {
        return Err(DongleUpdateError::InvalidPackage(
            "unreadable release version",
        ));
    }
    let file = entry
        .files
        .get("app")
        .ok_or(DongleUpdateError::InvalidPackage("missing app.bin"))?;
    if file.size < 8 || file.size > u64::from(APPLICATION_SIZE) {
        return Err(DongleUpdateError::InvalidPackage(
            "application exceeds its flash slot",
        ));
    }
    let image = read_asset(entry, "app", file)?;
    validate_app_image(&image)?;
    Ok(image)
}

fn validate_app_image(image: &[u8]) -> Result<(), DongleUpdateError> {
    if image.len() > APPLICATION_SIZE as usize {
        return Err(DongleUpdateError::InvalidPackage(
            "application exceeds its flash slot",
        ));
    }
    let invalid = DongleUpdateError::InvalidPackage("app.bin has invalid application vectors");
    let Some((stack, rest)) = image.split_first_chunk() else {
        return Err(invalid);
    };
    let Some(reset) = rest.first_chunk() else {
        return Err(invalid);
    };
    let stack = u32::from_le_bytes(*stack);
    let reset = u32::from_le_bytes(*reset);
    if !(RAM_ORIGIN..=RAM_END).contains(&stack)
        || !stack.is_multiple_of(8)
        || reset & 1 == 0
        || !(APP_ORIGIN..APP_ORIGIN + image.len() as u32).contains(&(reset & !1))
    {
        return Err(invalid);
    }
    Ok(())
}

fn read_asset(
    entry: &FirmwareEntry,
    key: &str,
    file: &super::FileEntry,
) -> Result<Vec<u8>, DongleUpdateError> {
    let source = entry
        .asset_source(key)
        .ok_or(DongleUpdateError::InvalidPackage("invalid asset source"))?;
    Ok(super::read_firmware(
        "dongle",
        source,
        key,
        &file.sha256,
        file.size,
    )?)
}

async fn flash_application(
    bootloader: &DongleTarget,
    entry: &FirmwareEntry,
    image: &[u8],
    reconnect_timeout: Duration,
    on_progress: &impl Fn(DongleUpdateProgress),
) -> Result<String, DongleUpdateError> {
    let found = bootloader.device().await?;
    let info = found.info();
    if super::read_bootloader_release(info)
        .await?
        .is_none_or(|version| version < entry.requires_bootloader)
    {
        return Err(DongleUpdateError::InvalidPackage(
            "bootloader is below the application's required version",
        ));
    }
    let device = info.open().await?;
    let interface = super::find_dfu_interface(&device)?;
    let alt = super::find_alt_for_slot(&device, interface, "APP")?;
    let interface = device.claim_interface(interface).await?;
    let dfu = super::dfu_download::open(device, interface, alt)
        .await
        .map_err(super::DfuError::from)?;
    super::dfu_download::download_image(
        dfu,
        Some(firmware_image::Component::DongleApp),
        image,
        |written, total| on_progress(DongleUpdateProgress::Flashing { written, total }),
    )
    .await?;
    on_progress(DongleUpdateProgress::Reconnecting);
    Ok(wait_for_mode(bootloader, false, reconnect_timeout)
        .await?
        .id)
}

#[cfg(test)]
mod fallback_hardware_tests;

#[cfg(test)]
mod hardware_tests;

#[cfg(test)]
mod pairing_hardware_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_payload_requires_in_slot_vectors() {
        let mut image = [0; 16];
        image[..4].copy_from_slice(&RAM_END.to_le_bytes());
        image[4..8].copy_from_slice(&(APP_ORIGIN + 9).to_le_bytes());
        validate_app_image(&image).unwrap();
        assert!(validate_app_image(&image[..8]).is_err());
        image[4..8].copy_from_slice(&(APP_ORIGIN + 17).to_le_bytes());
        assert!(validate_app_image(&image).is_err());
        image[..4].copy_from_slice(b"ODYS");
        assert!(validate_app_image(&image).is_err());
    }

    #[tokio::test]
    async fn invalid_release_is_rejected_before_usb_or_download() {
        for (version, files) in [
            (
                "invalid",
                serde_json::json!({"app": {"size": 8, "sha256": ""}}),
            ),
            ("0.1.16", serde_json::json!({})),
            (
                "0.1.16",
                serde_json::json!({"app": {"size": 0, "sha256": ""}}),
            ),
            (
                "0.1.16",
                serde_json::json!({"app": {
                    "size": u64::from(APPLICATION_SIZE) + 1, "sha256": ""
                }}),
            ),
        ] {
            let entry = serde_json::from_value(serde_json::json!({
                "version": version,
                "requires_bootloader": "1.0.0",
                "requires_netcore": "0.0.0",
                "min_desktop": "0.7.5",
                "files": files,
            }))
            .expect("valid manifest structure");
            let target = DongleTarget {
                id: "not-connected".into(),
                in_bootloader: false,
                factory_bootloader: false,
                bus: "absent".into(),
                ports: vec![1],
            };
            assert!(
                matches!(
                    update_dongle(target, entry, |_| {}).await,
                    Err(DongleUpdateError::InvalidPackage(_))
                ),
                "{version} {files}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_target_is_a_dongle_with_a_serial_number() {
        use odyssey_protocol::USB_VENDOR_ID;
        use odyssey_usb::find::made_up::MadeUp;

        let target = |product_id, serial| {
            let info = MadeUp {
                vendor_id: USB_VENDOR_ID,
                product_id,
                serial,
                address: 1,
                dfu_protocol: None,
            };
            let device = UsbDevice::from_info(info.info().unwrap()).unwrap();
            DongleTarget::from_device(&device)
                .map(|target| (target.in_bootloader, target.factory_bootloader))
        };
        let serial = Some("0123456789ABCDEF");
        assert_eq!(target(0x5212, serial), Some((false, false)));
        assert_eq!(target(0x5222, serial), Some((true, false)));
        assert_eq!(target(0x521f, serial), Some((true, true)));
        assert_eq!(target(0x5212, None), None);
        assert_eq!(target(0x5212, Some("")), None);
        // An ATS VM in update mode.
        assert_eq!(target(0x521f, Some("1235678")), None);
        assert_eq!(target(0x5211, Some("aabbccddeeff")), None);
    }

    #[test]
    fn physical_target_includes_bus_and_entire_port_chain() {
        let target = DongleTarget {
            id: "original".into(),
            in_bootloader: false,
            factory_bootloader: false,
            bus: "1".into(),
            ports: vec![2, 3],
        };
        let mut other = target.clone();
        other.id = "bootloader".into();
        other.in_bootloader = true;
        assert!(target.same_port(&other));
        other.bus = "2".into();
        assert!(!target.same_port(&other));
        other.bus = "1".into();
        other.ports = vec![3];
        assert!(!target.same_port(&other));
    }
}
