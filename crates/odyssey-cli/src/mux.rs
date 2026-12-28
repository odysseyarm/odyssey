//! Commands for the mux dongle.

use clap::Subcommand;
use eros::Context as _;
use odyssey_hub_server::firmware;
use odyssey_hub_server::firmware::dongle::{self, DongleUpdateProgress};
use odyssey_protocol::v1::{BondedDevice, PairingError};
use odyssey_usb::device::{MuxDevice, PairingEvent};
use odyssey_usb::find::UsbDevice;

use crate::usb_discovery::{format_bd_addr, list_muxes, product_name};

#[derive(Subcommand)]
pub(crate) enum MuxCommands {
    /// List all available mux dongles
    ListDevices,
    /// List currently connected BLE devices
    List,
    /// Read firmware version
    Version,
    /// Print USB interfaces and endpoints for the mux
    UsbInfo,
    /// Start pairing mode with optional timeout (ms)
    Pair {
        #[arg(short, long, default_value_t = 120000)]
        timeout: u32,
    },
    /// Cancel pairing mode
    PairCancel,
    /// Clear all bonds
    ClearBonds,
    /// Set up one mux with Odyssey's update stage and application
    ///
    /// Enter factory DFU before running. Uses the newest nightly mux release.
    /// To enter factory DFU, press and release pinhole reset on Laird/Ezurio
    /// or hold Bootloader while connecting USB on Fanstel. If nothing appears, repeat once.
    Provision,
}

fn select_mux(device_index: Option<usize>) -> eros::Result<UsbDevice> {
    let devices = list_muxes()?;

    if devices.is_empty() {
        eros::bail!("No mux found (VID:0x1915 PID:0x5212). Please connect a mux.");
    }

    if let Some(idx) = device_index {
        return Ok(devices
            .get(idx)
            .ok_or_else(|| {
                eros::error!(
                    "Device index {idx} not found. Use 'mux list-devices' to see available devices."
                )
            })?
            .clone());
    }
    if devices.len() > 1 {
        eros::bail!(
            "Multiple muxes found ({}). Please specify which one to use with --device <index>. Use 'mux list-devices' to list them.",
            devices.len()
        );
    }
    Ok(devices[0].clone())
}

async fn connect_to_mux(device_index: Option<usize>) -> eros::Result<MuxDevice> {
    MuxDevice::connect_usb(select_mux(device_index)?.into_info())
        .await
        .context("Failed to connect to mux")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))
}

fn cmd_list_devices() -> eros::Result<()> {
    let devices = list_muxes()?;

    if devices.is_empty() {
        println!("No muxes found (VID:0x1915 PID:0x5212)");
    } else {
        println!("Available muxes:");
        for (i, info) in devices.iter().map(UsbDevice::info).enumerate() {
            println!(
                "  [{}] VID:0x{:04X} PID:0x{:04X} - {}",
                i,
                info.vendor_id(),
                info.product_id(),
                product_name(info)
            );
        }
        println!();
        println!("Use --device <index> to select a specific mux");
    }
    Ok(())
}

async fn cmd_list(device: &MuxDevice) -> eros::Result<()> {
    let devices = device
        .request_devices()
        .await
        .context("Failed to get devices")?;

    if devices.is_empty() {
        println!("No devices currently connected");
    } else {
        println!("Connected devices ({}):", devices.len());
        for dev in &devices {
            println!("  {}", format_bd_addr(*dev));
        }
    }
    Ok(())
}

fn cmd_version(device: &MuxDevice) {
    let hello = device.hello();
    println!("Firmware version: {}", hello.firmware_version);
    let [major, minor, patch] = hello.protocol;
    println!("Protocol version: {major}.{minor}.{patch}");
}

async fn cmd_pair(device: &MuxDevice, timeout: u32) -> eros::Result<()> {
    println!("Starting pairing for {timeout} ms...");
    device
        .start_pairing(timeout)
        .await
        .context("Failed to start pairing")?;
    println!("Pairing started. Waiting for result...");
    let event = device
        .wait_pairing_event()
        .await
        .context("Error waiting for pairing event")?;
    let bond = new_bond(event)?;
    println!("Paired with device {}", format_bd_addr(bond.addr));
    Ok(())
}

/// The bond that pairing made. Every other outcome is an error, so that a script can tell.
fn new_bond(event: PairingEvent) -> eros::Result<BondedDevice> {
    match event {
        PairingEvent::Result(bond) => Ok(bond),
        PairingEvent::Failed(PairingError::Timeout) => eros::bail!("Pairing timed out"),
        PairingEvent::Failed(PairingError::Cancelled) => eros::bail!("Pairing cancelled"),
        PairingEvent::Failed(error) => eros::bail!("Pairing failed: {error:?}"),
    }
}

async fn cmd_pair_cancel(device: &MuxDevice) -> eros::Result<()> {
    println!("Cancelling pairing mode...");
    device
        .cancel_pairing()
        .await
        .context("Failed to cancel pairing")?;
    println!("Pairing cancelled");
    Ok(())
}

async fn cmd_clear_bonds(device: &MuxDevice) -> eros::Result<()> {
    println!("Clearing bonds...");
    device
        .clear_bonds()
        .await
        .context("Failed to clear bonds")?;
    println!("Bonds cleared");
    Ok(())
}

async fn cmd_usb_info(device_index: Option<usize>) -> eros::Result<()> {
    use nusb::transfer::{Bulk, In, Out};
    let device_info = select_mux(device_index)?.into_info();
    let dev = device_info.open().await.context("Failed to open device")?;
    println!(
        "Probing interfaces for VID:0x{:04X} PID:0x{:04X}",
        device_info.vendor_id(),
        device_info.product_id()
    );
    for idx in 0u8..8 {
        if let Ok(iface) = dev.claim_interface(idx).await {
            let bulk_in = iface.endpoint::<Bulk, In>(0x81).is_ok();
            let bulk_out = iface.endpoint::<Bulk, Out>(0x01).is_ok();
            let data_in = iface.endpoint::<Bulk, In>(0x82).is_ok();
            println!(
                "  iface {idx}: bulk_out 0x01={bulk_out}, bulk_in 0x81={bulk_in}, data_in 0x82={data_in}"
            );
        }
    }
    Ok(())
}

async fn cmd_provision(device_index: Option<usize>) -> eros::Result<()> {
    if device_index.is_some() {
        eros::bail!(
            "'mux provision' does not take --device. Connect exactly one mux in factory bootloader mode."
        );
    }

    let mut targets = dongle::connected_targets()
        .await
        .context("Failed to enumerate muxes")?
        .into_iter()
        .filter(|target| target.factory_bootloader);
    let Some(target) = targets.next() else {
        eros::bail!(
            "No mux in factory bootloader mode. Enter factory DFU and retry (see 'mux provision --help')."
        );
    };
    if targets.next().is_some() {
        eros::bail!(
            "Multiple muxes in factory bootloader mode. Disconnect all but the mux you want to provision."
        );
    }

    let mut manifest = firmware::load_manifest().context("Failed to load the firmware pack")?;
    let entry = manifest
        .devices
        .remove("dongle")
        .and_then(|device| device.firmwares.into_iter().next())
        .ok_or_else(|| eros::error!("The firmware pack has no mux release"))?;

    println!(
        "Provisioning mux {} with Odyssey firmware {}.",
        target.id, entry.version
    );
    eprintln!("Keep the mux connected during setup. If setup fails, enter factory DFU and retry.");
    let id = dongle::provision_dongle(target, entry, |progress| match progress {
        DongleUpdateProgress::Downloading => println!("Downloading provisioning firmware..."),
        DongleUpdateProgress::WaitingForButton => {
            println!(
                "Enter factory DFU again: press and release pinhole reset on Laird/Ezurio, or hold Bootloader while connecting USB on Fanstel. If nothing appears, repeat once."
            );
        }
        DongleUpdateProgress::InstallingBootloader => println!("Installing Odyssey update stage..."),
        DongleUpdateProgress::WaitingForBootloader => println!("Waiting for Odyssey DFU..."),
        DongleUpdateProgress::Flashing { written, total } => {
            println!("Flashing Odyssey firmware: {written}/{total} bytes");
        }
        DongleUpdateProgress::Reconnecting => println!("Waiting for mux to reconnect..."),
    })
    .await
    .context("Mux provisioning failed")?;
    println!("Provisioned mux {id}.");
    Ok(())
}

pub(crate) async fn handle_command(
    device_index: Option<usize>,
    command: MuxCommands,
) -> eros::Result<()> {
    match command {
        MuxCommands::ListDevices => cmd_list_devices(),
        MuxCommands::UsbInfo => cmd_usb_info(device_index).await,
        MuxCommands::Provision => cmd_provision(device_index).await,
        MuxCommands::List => {
            let device = connect_to_mux(device_index).await?;
            cmd_list(&device).await
        }
        MuxCommands::Version => {
            cmd_version(&connect_to_mux(device_index).await?);
            Ok(())
        }
        MuxCommands::Pair { timeout } => {
            let device = connect_to_mux(device_index).await?;
            cmd_pair(&device, timeout).await
        }
        MuxCommands::PairCancel => {
            let device = connect_to_mux(device_index).await?;
            cmd_pair_cancel(&device).await
        }
        MuxCommands::ClearBonds => {
            let device = connect_to_mux(device_index).await?;
            cmd_clear_bonds(&device).await
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_protocol::DeviceName;

    use super::*;

    #[test]
    fn pairing_succeeds_only_with_a_bond() {
        let bond = BondedDevice {
            addr: [3; 6],
            name: DeviceName::from_str_lossy("unit"),
        };
        assert_eq!(new_bond(PairingEvent::Result(bond.clone())).unwrap(), bond);
        for error in [
            PairingError::Timeout,
            PairingError::Cancelled,
            PairingError::BondsFull,
        ] {
            new_bond(PairingEvent::Failed(error)).unwrap_err();
        }
    }
}
