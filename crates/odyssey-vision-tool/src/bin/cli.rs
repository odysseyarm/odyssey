//! Reads the near-field and wide-field sensor product ids of the first unit in USB transport
//! mode.
#![expect(
    clippy::print_stderr,
    reason = "command-line tool: stderr is its interface"
)]

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use eros::{Context as _, Result};
use odyssey_protocol::Port;
use odyssey_usb::device::VmDevice;
use odyssey_vision_tool::usb_trackers;

#[derive(Parser)]
#[command(about = "Read sensor product IDs from the first available USB device")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Connect to the first device in USB transport mode.
    Usb,
}

/// Connects to the first device that is in USB transport mode.
/// Devices in other modes are reported and skipped.
async fn connect_first_usb_mode_device() -> Result<VmDevice> {
    let trackers = usb_trackers(|skipped| eprintln!("Skipping {skipped}")).await?;
    let Some(info) = trackers.into_iter().next() else {
        eros::bail!("No device in USB mode found")
    };
    VmDevice::connect_usb(info)
        .await
        .context("failed to connect to device")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))
}

async fn run(device: &VmDevice) -> Result<()> {
    let nf_pid = device
        .product_id(Port::Nf)
        .await
        .context("failed to read nearfield product id")?;
    let wf_pid = device
        .product_id(Port::Wf)
        .await
        .context("failed to read widefield product id")?;
    eprintln!("Nearfield Product ID: 0x{nf_pid:x}");
    eprintln!("Widefield Product ID: 0x{wf_pid:x}");
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let Args {
        command: Command::Usb,
    } = Args::parse();

    let result = match connect_first_usb_mode_device().await {
        Ok(device) => run(&device).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e:#?}");
            ExitCode::FAILURE
        }
    }
}
