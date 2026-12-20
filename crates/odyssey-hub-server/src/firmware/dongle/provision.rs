//! Setup of a dongle that still runs its factory bootloader.
//!
//! Odyssey's update stage goes in over Nordic serial DFU, with a bridge image first when one
//! is needed, and the application then goes in through that stage.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use nusb::hotplug::{HotplugEvent, HotplugWatch};
use serialport::{SerialPort, SerialPortType};

use super::layout::{
    BONDS_ORIGIN, FANSTEL_START, FLASH_PAGE, LAIRD_START, STAGE_ORIGIN, STAGE_SIZE,
};
use super::nordic::{self, Link, Package, Query};
use super::{
    DongleTarget, DongleUpdateError, DongleUpdateProgress, FACTORY_BOOTLOADER_PID, FirmwareEntry,
    VID, connected_targets, download_application, enter_bootloader, flash_application, package,
    read_asset,
};

const SERIAL_PORT_TIMEOUT: Duration = Duration::from_secs(10);
const BUTTON_TIMEOUT: Duration = Duration::from_secs(120);
// Allow the stage's three 60-second trials plus USB reconnect.
const TAKEOVER_TIMEOUT: Duration = Duration::from_secs(200);
const APP_RECONNECT_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_ZIP_SIZE: u64 = 1024 * 1024;
const BRIDGE_SIZE: u32 = 204_800;

#[derive(Clone, Copy)]
struct Vendor {
    start: u32,
    bridge: &'static str,
    bootloader: &'static str,
}

const VENDORS: [Vendor; 2] = [
    Vendor {
        start: LAIRD_START,
        bridge: "bridge-laird",
        bootloader: "bootloader-laird",
    },
    Vendor {
        start: FANSTEL_START,
        bridge: "bridge-fanstel",
        bootloader: "bootloader-fanstel",
    },
];

fn candidates(query: Query) -> Result<Vec<Vendor>, DongleUpdateError> {
    let vendors: Vec<_> = VENDORS
        .into_iter()
        .filter(|vendor| vendor.start == query.bootloader_start)
        .collect();
    if vendors.is_empty() {
        return Err(DongleUpdateError::InvalidPackage(
            "unsupported factory bootloader address",
        ));
    }
    Ok(vendors)
}

/// Installs Odyssey's update stage and application without replacing factory DFU.
///
/// Returns the reconnected application's full USB serial, which can differ from the factory serial.
/// After `WaitingForButton`, the caller must instruct the user to press the dongle's pinhole button
/// without moving the dongle to another USB port.
///
/// # Errors
/// Returns [`DongleUpdateError`] for source, layout, identity, serial, or DFU failures.
pub async fn provision_dongle(
    target: DongleTarget,
    entry: FirmwareEntry,
    on_progress: impl Fn(DongleUpdateProgress) + Send + Sync + 'static,
) -> Result<String, DongleUpdateError> {
    if !target.factory_bootloader {
        return Err(DongleUpdateError::FactoryBootloaderRequired);
    }
    let factory = target.device().await?;
    if factory.product_id() != FACTORY_BOOTLOADER_PID
        || !matches!(target.id.len(), 12 | 16)
        || !target.id.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(DongleUpdateError::IdentityChanged);
    }
    let stage_version = nordic_version(&entry.requires_bootloader)?;
    let on_progress = Arc::new(on_progress);
    on_progress(DongleUpdateProgress::Downloading);
    let (mut link, mut query) = query_factory(target.clone()).await?;
    let vendors = candidates(query)?;
    validate_target(vendors[0], query, stage_version)?;
    let image = download_application(&entry).await?;
    let mut stages = Vec::with_capacity(vendors.len());
    for vendor in &vendors {
        stages.push(download_package(&entry, vendor.bootloader, STAGE_SIZE).await?);
    }
    let incoming = stages
        .iter()
        .map(|stage| stage.image.len() as u32)
        .max()
        .ok_or(DongleUpdateError::InvalidPackage("missing update stage"))?;
    let selected = if needs_bridge(query, incoming)? {
        let mut bridges = Vec::with_capacity(vendors.len());
        for vendor in &vendors {
            let bridge = download_package(&entry, vendor.bridge, BRIDGE_SIZE).await?;
            validate_bridge_placement(query, bridge.image.len() as u32)?;
            bridges.push(bridge);
        }
        // Subscribe before EXECUTE so a rapid disconnect cannot be mistaken for the old DFU instance.
        let mut watch = nusb::watch_devices()?;
        if target.device().await?.id() != factory.id() {
            return Err(DongleUpdateError::IdentityChanged);
        }
        let progress = Arc::clone(&on_progress);
        let selected = tokio::task::spawn_blocking(move || {
            link.flash_first_accepted(&bridges, |written, total| {
                progress(DongleUpdateProgress::Flashing { written, total });
            })
        })
        .await??;
        on_progress(DongleUpdateProgress::WaitingForButton);
        let ready = tokio::time::timeout(BUTTON_TIMEOUT, async {
            while let Some(event) = watch.next().await {
                if matches!(event, HotplugEvent::Disconnected(id) if id == factory.id()) {
                    return wait_for_port(&target, &mut watch, |found| found.factory_bootloader)
                        .await;
                }
            }
            Err(DongleUpdateError::IdentityChanged)
        })
        .await
        .map_err(|_elapsed| DongleUpdateError::FactoryBootloaderTimeout)??;
        (link, query) = query_factory(ready).await?;
        validate_target(vendors[selected], query, stage_version)?;
        if !can_stage(query, incoming)? {
            return Err(DongleUpdateError::InvalidPackage(
                "update stage still cannot be staged below saved bonds after the bridge",
            ));
        }
        Some(selected)
    } else if target.device().await?.id() != factory.id() {
        return Err(DongleUpdateError::IdentityChanged);
    } else {
        None
    };
    let mut watch = nusb::watch_devices()?;
    on_progress(DongleUpdateProgress::InstallingBootloader);
    tokio::task::spawn_blocking(move || match selected {
        Some(index) => link.flash(&stages[index], |_, _| {}),
        None => link.flash_first_accepted(&stages, |_, _| {}).map(|_| ()),
    })
    .await??;

    let odyssey = tokio::time::timeout(
        TAKEOVER_TIMEOUT,
        wait_for_port(&target, &mut watch, |found| !found.factory_bootloader),
    )
    .await
    .map_err(|_elapsed| DongleUpdateError::ReconnectTimeout)??;
    on_progress(DongleUpdateProgress::WaitingForBootloader);
    let bootloader = enter_bootloader(&odyssey).await?;
    flash_application(
        &bootloader,
        &entry,
        &image,
        APP_RECONNECT_TIMEOUT,
        &*on_progress,
    )
    .await
}

async fn wait_for_port(
    target: &DongleTarget,
    watch: &mut HotplugWatch,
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

async fn query_factory(
    target: DongleTarget,
) -> Result<(Link<Box<dyn SerialPort>>, Query), DongleUpdateError> {
    tokio::task::spawn_blocking(move || {
        let deadline = Instant::now() + SERIAL_PORT_TIMEOUT;
        let port = loop {
            if let Some(port) = serial_port(&target)? {
                break port;
            }
            if Instant::now() >= deadline {
                return Err(DongleUpdateError::SerialPortUnavailable);
            }
            // USB arrival can precede creation of the CDC serial port.
            std::thread::sleep(Duration::from_millis(100));
        };
        let mut link = nordic::open(&port)?;
        let query = link.query()?;
        Ok((link, query))
    })
    .await?
}

fn serial_port(target: &DongleTarget) -> Result<Option<String>, DongleUpdateError> {
    let ports = serialport::available_ports().map_err(nordic::Error::from)?;
    let mut matches = ports.into_iter().filter(|port| {
        // macOS lists both a dial-in node and a callout node for the same interface.
        if cfg!(target_os = "macos") && !port.port_name.starts_with("/dev/cu.") {
            return false;
        }
        matches!(&port.port_type, SerialPortType::UsbPort(info)
        if info.vid == VID && info.pid == FACTORY_BOOTLOADER_PID
        && info.location.as_ref().is_some_and(|location| {
            let bus = location.bus_id();
            // nusb pads Linux bus numbers and formats macOS bus numbers in hexadecimal.
            let same_bus = if cfg!(target_os = "linux") {
                target.bus.trim_start_matches('0') == bus
            } else if cfg!(target_os = "macos") {
                u8::from_str_radix(&target.bus, 16)
                    .is_ok_and(|value| bus.parse::<u8>() == Ok(value))
            } else {
                target.bus == bus
            };
            same_bus && location.port_chain() == target.ports
        }))
    });
    match (matches.next(), matches.next()) {
        (Some(port), None) => Ok(Some(port.port_name)),
        (None, _) => Ok(None),
        _ => Err(DongleUpdateError::SerialPortUnavailable),
    }
}

async fn download_package(
    entry: &FirmwareEntry,
    key: &str,
    max_image: u32,
) -> Result<Package, DongleUpdateError> {
    let file = entry
        .files
        .get(key)
        .ok_or(DongleUpdateError::InvalidPackage("missing Nordic ZIP"))?;
    if file.size == 0 || file.size > MAX_ZIP_SIZE {
        return Err(DongleUpdateError::InvalidPackage("invalid Nordic ZIP size"));
    }
    let bytes = read_asset(entry, key, file)?;
    tokio::task::spawn_blocking(move || package::parse(&bytes, max_image)).await?
}

fn nordic_version(version: &semver::Version) -> Result<u32, DongleUpdateError> {
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(DongleUpdateError::InvalidPackage(
            "invalid Nordic firmware version",
        ));
    }
    version
        .major
        .checked_mul(10_000)
        .zip(version.minor.checked_mul(100))
        .and_then(|(major, minor)| major.checked_add(minor))
        .and_then(|prefix| prefix.checked_add(version.patch))
        .and_then(|version| u32::try_from(version).ok())
        .filter(|version| *version != 0)
        .ok_or(DongleUpdateError::InvalidPackage(
            "invalid Nordic firmware version",
        ))
}

fn validate_target(
    vendor: Vendor,
    query: Query,
    stage_version: u32,
) -> Result<(), DongleUpdateError> {
    if query.bootloader_start != vendor.start || query.application_origin != STAGE_ORIGIN {
        return Err(DongleUpdateError::InvalidPackage(
            "factory DFU flash layout does not match the vendor",
        ));
    }
    if query.application_version > stage_version {
        return Err(DongleUpdateError::InvalidPackage(
            "factory DFU reports an application newer than the requested update stage",
        ));
    }
    Ok(())
}

fn staging_end(query: Query, image_size: u32) -> Result<u32, DongleUpdateError> {
    let invalid = || DongleUpdateError::InvalidPackage("invalid Nordic staging bounds");
    let installed_end = query
        .application_origin
        .checked_add(query.installed_size)
        .filter(|end| *end <= query.bootloader_start)
        .ok_or_else(invalid)?;
    align_page(installed_end)?
        .checked_add(align_page(image_size)?)
        .ok_or_else(invalid)
}

fn can_stage(query: Query, image_size: u32) -> Result<bool, DongleUpdateError> {
    Ok(staging_end(query, image_size)? <= BONDS_ORIGIN)
}

fn needs_bridge(query: Query, image_size: u32) -> Result<bool, DongleUpdateError> {
    // A stage reinstall must invalidate the journal even when its confirmed app cannot detach.
    Ok(query.installed_size == STAGE_SIZE || !can_stage(query, image_size)?)
}

fn validate_bridge_placement(query: Query, image_size: u32) -> Result<(), DongleUpdateError> {
    if image_size != BRIDGE_SIZE {
        return Err(DongleUpdateError::InvalidPackage(
            "invalid bridge image size",
        ));
    }
    if can_stage(query, image_size)? {
        return Ok(());
    }
    // Nordic falls back to an in-place write only when staging would cross its bootloader.
    let in_place_end = query
        .application_origin
        .checked_add(align_page(image_size)?);
    if staging_end(query, image_size)? <= query.bootloader_start
        || in_place_end.is_none_or(|end| end > BONDS_ORIGIN)
    {
        return Err(DongleUpdateError::InvalidPackage(
            "neither the update stage nor an in-place bridge can be written safely below saved bonds",
        ));
    }
    Ok(())
}

fn align_page(value: u32) -> Result<u32, DongleUpdateError> {
    value
        .checked_next_multiple_of(FLASH_PAGE)
        .ok_or(DongleUpdateError::InvalidPackage(
            "flash page alignment overflows",
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisioning_preserves_bonds_for_both_factory_layouts() {
        for start in [LAIRD_START, FANSTEL_START] {
            let installed = |size| Query {
                bootloader_start: start,
                application_version: 10_000,
                application_origin: STAGE_ORIGIN,
                installed_size: size,
            };
            let old = installed(0xCB000);
            let vendors = candidates(old).unwrap();
            assert_eq!(vendors.len(), 2);
            validate_target(vendors[0], old, 10_000).unwrap();
            assert!(validate_target(vendors[0], old, 9_999).is_err());
            assert!(
                candidates(Query {
                    bootloader_start: start + FLASH_PAGE,
                    ..old
                })
                .is_err()
            );
            for query in [installed(0), installed(0x10000)] {
                assert!(can_stage(query, STAGE_SIZE).unwrap());
            }
            assert!(needs_bridge(installed(STAGE_SIZE), STAGE_SIZE).unwrap());
            assert!(!needs_bridge(installed(0), STAGE_SIZE).unwrap());
            validate_bridge_placement(installed(STAGE_SIZE), BRIDGE_SIZE).unwrap();
            assert!(validate_bridge_placement(installed(STAGE_SIZE), STAGE_SIZE).is_err());
            assert!(!can_stage(old, STAGE_SIZE).unwrap());
            validate_bridge_placement(old, BRIDGE_SIZE).unwrap();
            assert!(can_stage(installed(BRIDGE_SIZE), STAGE_SIZE).unwrap());
            let between = installed(BONDS_ORIGIN - STAGE_ORIGIN - STAGE_SIZE + FLASH_PAGE);
            assert!(!can_stage(between, STAGE_SIZE).unwrap());
            let short_bridge = start - (STAGE_ORIGIN + between.installed_size);
            assert!(validate_bridge_placement(between, short_bridge).is_err());
            can_stage(installed(u32::MAX), STAGE_SIZE).unwrap_err();
        }
    }
}
