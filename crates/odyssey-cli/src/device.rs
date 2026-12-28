//! Commands for lite/vm devices connected directly over USB.

use clap::Subcommand;
use eros::Context as _;
use odyssey_protocol::v1::{Capabilities, TransportMode};
use odyssey_usb::device::VmDevice;
use odyssey_usb::find::UsbDevice;

use crate::usb_discovery::{
    format_bd_addr, list_nordic_devices, list_vm_usb_devices, product_name,
};

#[derive(Subcommand)]
pub(crate) enum DeviceCommands {
    /// List all available devices
    ListDevices,
    /// Read firmware version
    Version,
    /// Start pairing mode with optional timeout (ms)
    Pair {
        #[arg(short, long, default_value_t = 120000)]
        timeout: u32,
    },
    /// Cancel pairing mode
    PairCancel,
    /// Clear every stored bond
    ClearBond,
    /// List the bonds stored on the unit
    ListBonds,
    /// Remove one bond
    RemoveBond {
        /// Address of the bonded host as `list-bonds` prints it: six colon-separated hex
        /// bytes, most significant first, the order Bluetooth tools display
        addr: String,
    },
    /// Calibrate accelerometer
    ///
    /// Older builds saved files that correct in the wrong direction, and nothing in such a file
    /// shows it. If you don't know which build made a file, calibrate again.
    AccelCalib {
        /// Number of samples per orientation. A tracker takes 800 or 1000 a second
        #[arg(short, default_value_t = 4000)]
        samples: usize,
        /// Gravity value
        #[arg(short, default_value_t = 9.80665)]
        gravity: f64,
        /// Output JSON file
        output: String,
    },
    /// Calibrate gyroscope
    GyroCalib {
        /// Number of samples. A tracker takes 800 or 1000 a second
        #[arg(short, default_value_t = 4000)]
        samples: usize,
        /// Output JSON file
        output: String,
    },
    /// Stream accelerometer data
    Stream,
}

// Firmware picks USB or BLE itself, so the reported mode never excludes a device.
async fn list_devices() -> eros::Result<Vec<UsbDevice>> {
    let mut devices = Vec::new();
    for device in list_vm_usb_devices()? {
        let info = device.info();
        match VmDevice::probe_transport_mode(info).await {
            Ok(mode) => {
                if !matches!(mode, TransportMode::Usb) {
                    eprintln!(
                        "Info: {:04X}:{:04X} is in {:?} mode",
                        info.vendor_id(),
                        info.product_id(),
                        mode
                    );
                }
                devices.push(device);
            }
            Err(e) => {
                eprintln!(
                    "Skipping device {:04X}:{:04X}: transport probe failed: {e}",
                    info.vendor_id(),
                    info.product_id()
                );
            }
        }
    }
    Ok(devices)
}

async fn connect_to_device(device_index: Option<usize>) -> eros::Result<VmDevice> {
    // Explicit indices refer to the unfiltered enumeration printed by
    // `list-devices`. Probing or filtering first would renumber devices.
    let device_info = if let Some(idx) = device_index {
        list_vm_usb_devices()?
            .get(idx)
            .ok_or_else(|| {
                eros::error!(
                    "Device index {idx} not found. Use 'device list-devices' to see available devices."
                )
            })?
            .clone()
    } else {
        let devices = list_devices().await?;
        if devices.is_empty() {
            eros::bail!("No device found. Please connect a device.");
        }
        if devices.len() > 1 {
            eros::bail!(
                "Multiple devices found ({}). Please specify which one to use with --device <index>. Use 'device list-devices' to list them.",
                devices.len()
            );
        }
        devices[0].clone()
    };

    VmDevice::connect_usb_any_mode(device_info.into_info())
        .await
        .context("Failed to connect to device")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))
}

async fn cmd_list_devices() -> eros::Result<()> {
    let all_usb_devices = list_vm_usb_devices()?;

    if all_usb_devices.is_empty() {
        println!("No devices found (VID:0x1915, PID:0x520F/0x5210/0x5211)");

        // With no match, list every Nordic device as a debugging aid.
        let nordic_devices = list_nordic_devices()?;

        if !nordic_devices.is_empty() {
            println!("\nOther Nordic (VID:0x1915) devices found:");
            for info in nordic_devices {
                println!(
                    "  VID:0x{:04X} PID:0x{:04X} - {}",
                    info.vendor_id(),
                    info.product_id(),
                    product_name(&info)
                );
            }
        }
    } else {
        println!("Found {} USB device(s):", all_usb_devices.len());
        for (i, info) in all_usb_devices.iter().map(UsbDevice::info).enumerate() {
            println!(
                "  [{}] VID:0x{:04X} PID:0x{:04X} - {}",
                i,
                info.vendor_id(),
                info.product_id(),
                product_name(info)
            );
            println!(
                "      Bus: {:?}, Address: {}",
                info.bus_id(),
                info.device_address()
            );

            match VmDevice::probe_transport_mode(info).await {
                Ok(mode) => println!("      Transport mode: {mode:?}"),
                Err(e) => println!("      Transport mode: probe failed ({e})"),
            }

            println!("      Interfaces:");
            for iface in info.interfaces() {
                println!(
                    "        Interface {}: class=0x{:02X} subclass=0x{:02X}",
                    iface.interface_number(),
                    iface.class(),
                    iface.subclass()
                );
            }
        }
        println!();
        println!("Use --device <index> to select a specific device");
    }
    Ok(())
}

fn cmd_version(device: &VmDevice) {
    let hello = device.hello();
    println!("Firmware version: {}", hello.firmware_version);
    let [major, minor, patch] = hello.protocol;
    println!("Protocol version: {major}.{minor}.{patch}");
}

async fn cmd_pair(device: &VmDevice, timeout: u32) -> eros::Result<()> {
    println!("Starting pairing mode (timeout: {timeout}ms)...");

    device
        .start_pairing(timeout)
        .await
        .context("Failed to start pairing")?;
    println!("Pairing mode started, waiting for device...");

    let bond = device
        .wait_pairing_event()
        .await
        .context("Pairing failed")?;
    println!("{}", paired_message(bond.addr));
    Ok(())
}

/// Names the new bond the way `list-bonds` does and `remove-bond` takes it.
fn paired_message(addr: [u8; 6]) -> String {
    format!(
        "Successfully paired with device: {}",
        display_bond_addr(addr)
    )
}

async fn cmd_pair_cancel(device: &VmDevice) -> eros::Result<()> {
    device
        .cancel_pairing()
        .await
        .context("Failed to cancel pairing")?;
    println!("Pairing cancelled");
    Ok(())
}

async fn cmd_clear_bond(device: &VmDevice) -> eros::Result<()> {
    device.clear_bond().await.context("Failed to clear bond")?;
    println!("Every bond cleared successfully");
    Ok(())
}
/// The unit reports addresses little-endian, as on air. People read and type them
/// the other way round.
fn display_bond_addr(mut addr: [u8; 6]) -> String {
    addr.reverse();
    format_bd_addr(addr)
}

fn parse_bond_addr(text: &str) -> eros::Result<[u8; 6]> {
    let mut addr = [0u8; 6];
    let mut parts = text.split(':');
    for byte in addr.iter_mut().rev() {
        let part = parts
            .next()
            .ok_or_else(|| eros::error!("address must have six colon-separated bytes"))?;
        *byte = u8::from_str_radix(part, 16).context("address byte is not hex")?;
    }
    if parts.next().is_some() {
        return Err(eros::error!("address must have six colon-separated bytes"));
    }
    Ok(addr)
}

fn require_bond_management(device: &VmDevice) -> eros::Result<()> {
    if !device
        .hello()
        .capabilities
        .contains(Capabilities::BOND_MANAGEMENT)
    {
        eros::bail!("this unit's firmware cannot list or remove single bonds");
    }
    Ok(())
}

async fn cmd_list_bonds(device: &VmDevice) -> eros::Result<()> {
    require_bond_management(device)?;
    let bonds = device.list_bonds().await.context("Failed to list bonds")?;
    if bonds.is_empty() {
        println!("No bonds");
    }
    for bond in bonds {
        println!(
            "{}{}",
            display_bond_addr(bond.addr),
            if bond.connected { " (connected)" } else { "" }
        );
    }
    Ok(())
}

async fn cmd_remove_bond(device: &VmDevice, addr: [u8; 6]) -> eros::Result<()> {
    require_bond_management(device)?;
    device
        .remove_bond(addr)
        .await
        .context("Failed to remove bond")?;
    println!("Bond removed");
    Ok(())
}

pub(crate) async fn handle_command(
    device_index: Option<usize>,
    command: DeviceCommands,
) -> eros::Result<()> {
    match command {
        DeviceCommands::ListDevices => cmd_list_devices().await,
        DeviceCommands::Version => {
            cmd_version(&connect_to_device(device_index).await?);
            Ok(())
        }
        DeviceCommands::Pair { timeout } => {
            let device = connect_to_device(device_index).await?;
            cmd_pair(&device, timeout).await
        }
        DeviceCommands::PairCancel => {
            let device = connect_to_device(device_index).await?;
            cmd_pair_cancel(&device).await
        }
        DeviceCommands::ClearBond => {
            let device = connect_to_device(device_index).await?;
            cmd_clear_bond(&device).await
        }
        DeviceCommands::ListBonds => {
            let device = connect_to_device(device_index).await?;
            cmd_list_bonds(&device).await
        }
        DeviceCommands::RemoveBond { addr } => {
            let addr = parse_bond_addr(&addr)?;
            let device = connect_to_device(device_index).await?;
            cmd_remove_bond(&device, addr).await
        }
        DeviceCommands::AccelCalib {
            samples,
            gravity,
            output,
        } => {
            crate::calibration::validate_sample_count(samples)?;
            crate::calibration::validate_gravity(gravity)?;
            let mut device = connect_to_device(device_index).await?;
            crate::calibration::cmd_accel_calib(&mut device, samples, gravity, &output).await
        }
        DeviceCommands::GyroCalib { samples, output } => {
            crate::calibration::validate_sample_count(samples)?;
            let mut device = connect_to_device(device_index).await?;
            crate::calibration::cmd_gyro_calib(&mut device, samples, &output).await
        }
        DeviceCommands::Stream => {
            let mut device = connect_to_device(device_index).await?;
            crate::calibration::cmd_stream(&mut device).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_shown_after_pairing_removes_that_bond() {
        let addr = [1, 2, 3, 4, 5, 6];
        let message = paired_message(addr);
        let (_, shown) = message.rsplit_once(' ').unwrap();
        assert_eq!(parse_bond_addr(shown).unwrap(), addr);
    }
}
