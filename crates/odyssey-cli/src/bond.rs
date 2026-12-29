//! `bond`: pairs a dongle and a device that are both plugged in, without a pairing window.

use clap::Args;
use eros::Context as _;
use odyssey_usb::device::{MuxDevice, VmDevice};
use odyssey_usb::find::UsbDevice;

use crate::usb_discovery::{format_bd_addr, list_muxes, list_vm_usb_devices};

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

async fn pick_mux(index: Option<usize>) -> eros::Result<MuxDevice> {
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
    MuxDevice::connect_usb(dongle.into_info())
        .await
        .context("Failed to connect to dongle")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))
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

pub(crate) async fn handle_bond(args: BondArgs) -> eros::Result<()> {
    let mux = pick_mux(args.mux).await?;
    let device = pick_device(args.device).await?;
    let paired = mux
        .pair_tracker(&device)
        .await
        .context("Failed to pair the device with the dongle")?;
    println!(
        "Bond created successfully: dongle {} <-> device {}",
        format_bd_addr(paired.dongle),
        format_bd_addr(paired.tracker)
    );
    if paired.connected_elsewhere {
        println!(
            "The device is still connected to another host. It connects to the dongle once that link ends."
        );
    }
    Ok(())
}
