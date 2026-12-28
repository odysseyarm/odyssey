//! `bond`: writes a matching bond entry to a dongle and a device by hand.

use clap::Args;
use eros::Context as _;
use odyssey_protocol::v1::{BondRecord, Capabilities};
use odyssey_usb::device::{MuxDevice, VmDevice};
use odyssey_usb::find::UsbDevice;

use crate::usb_discovery::{format_bd_addr, list_muxes, list_vm_usb_devices};

/// BLE security level 2: encrypted and authenticated.
const SECURITY_LEVEL_ENCRYPTED_AUTHENTICATED: u8 = 2;

#[derive(Args)]
pub(crate) struct BondArgs {
    /// Index of the dongle to use (use 'mux list-devices' to see available dongles)
    #[arg(short = 'm', long)]
    pub mux: Option<usize>,

    /// Index of the device to use (use 'device list-devices' to see available devices)
    #[arg(short = 'd', long)]
    pub device: Option<usize>,
}

async fn list_vm_devices() -> eros::Result<Vec<UsbDevice>> {
    let mut devices = Vec::new();
    for device in list_vm_usb_devices()? {
        let info = device.info();
        match VmDevice::probe_transport_mode(info).await {
            Ok(_) => devices.push(device),
            Err(e) => eprintln!(
                "Skipping {:04X}:{:04X}: probe failed: {e}",
                info.vendor_id(),
                info.product_id()
            ),
        }
    }
    Ok(devices)
}

async fn pick_mux(index: Option<usize>) -> eros::Result<(MuxDevice, [u8; 6])> {
    let muxes = list_muxes()?;
    if muxes.is_empty() {
        eros::bail!("No dongle found (VID:0x1915 PID:0x5212)");
    }
    let dongle = if let Some(i) = index {
        muxes
            .into_iter()
            .nth(i)
            .ok_or_else(|| eros::error!("Dongle index {i} not found"))?
    } else {
        if muxes.len() > 1 {
            eros::bail!(
                "Multiple dongles found ({}). Specify one with --mux <index>.",
                muxes.len()
            );
        }
        muxes
            .into_iter()
            .next()
            .ok_or_else(|| eros::error!("No dongle found"))?
    };
    let uuid = dongle
        .uuid()
        .ok_or_else(|| eros::error!("The dongle's USB serial number is not its address"))?;
    let dongle_bd_addr = odyssey_protocol::control::ble_address(uuid);
    let mux = MuxDevice::connect_usb(dongle.into_info())
        .await
        .context("Failed to connect to dongle")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))?;
    Ok((mux, dongle_bd_addr))
}

async fn pick_device(index: Option<usize>) -> eros::Result<VmDevice> {
    // Keep explicit indices aligned with `device list-devices`, even when an
    // earlier device cannot be probed.
    let devs = if index.is_some() {
        list_vm_usb_devices()?
    } else {
        list_vm_devices().await?
    };
    if devs.is_empty() {
        eros::bail!("No device found.");
    }
    let device = if let Some(i) = index {
        devs.into_iter()
            .nth(i)
            .ok_or_else(|| eros::error!("Device index {i} not found"))?
    } else {
        if devs.len() > 1 {
            eros::bail!(
                "Multiple devices found ({}). Specify one with --device <index>.",
                devs.len()
            );
        }
        devs.into_iter()
            .next()
            .ok_or_else(|| eros::error!("No device found"))?
    };
    VmDevice::connect_usb_any_mode(device.into_info())
        .await
        .context("Failed to connect to device")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))
}

fn bond_entry(bd_addr: [u8; 6], ltk: [u8; 16], irk: [u8; 16]) -> BondRecord {
    BondRecord {
        addr: bd_addr,
        ltk,
        security_level: SECURITY_LEVEL_ENCRYPTED_AUTHENTICATED,
        bonded: true,
        irk: Some(irk),
    }
}

pub(crate) async fn handle_bond(args: BondArgs) -> eros::Result<()> {
    use rand::RngCore as _;

    let (mux, dongle_bd_addr) = pick_mux(args.mux).await?;
    let device = pick_device(args.device).await?;

    let uuid: [u8; 6] = device
        .read_uuid()
        .await
        .context("Failed to read device UUID")?;
    if !device
        .hello()
        .capabilities
        .contains(Capabilities::DERIVED_BLE_ADDRESS)
    {
        eros::bail!("this unit's BLE address is not derived from its uuid");
    }
    let device_bd_addr = odyssey_protocol::control::ble_address(uuid);

    println!("Dongle BD addr: {}", format_bd_addr(dongle_bd_addr));
    println!("Device BD addr: {}", format_bd_addr(device_bd_addr));

    // Both sides of the bond hold the same LTK and IRK.
    let mut rng = rand::thread_rng();
    let mut ltk = [0u8; 16];
    let mut irk = [0u8; 16];
    rng.fill_bytes(&mut ltk);
    rng.fill_bytes(&mut irk);

    // The dongle's entry names the device it connects to.
    let dongle_entry = bond_entry(device_bd_addr, ltk, irk);

    // The device's entry names the dongle it expects to connect to it.
    let device_entry = bond_entry(dongle_bd_addr, ltk, irk);

    // The dongle forgets the tracker it had, so it goes last.
    println!("Sending bond to device...");
    device
        .add_bond(device_entry)
        .await
        .context("Failed to add bond to device")?;
    println!("Device: bond added");

    println!("Sending bond to dongle...");
    mux.add_bond(dongle_entry)
        .await
        .context("Failed to add bond to dongle")?;
    println!("Dongle: bond added");

    println!(
        "Bond created successfully: dongle {} <-> device {}",
        format_bd_addr(dongle_bd_addr),
        format_bd_addr(device_bd_addr)
    );
    Ok(())
}
