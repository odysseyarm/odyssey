//! CLI for managing ATS devices, through a mux dongle or a direct USB connection.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "command-line tool: stdout/stderr is its interface"
)]

use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod accessory;
mod bond;
mod calibration;
mod device;
#[cfg(target_os = "linux")]
mod devices;
#[cfg(not(target_os = "linux"))]
mod devices {
    pub(super) fn run() -> eros::Result<()> {
        eros::bail!("devices requires Linux")
    }
}
mod mux;
mod usb_discovery;

#[derive(Parser)]
#[command(name = "odyssey-cli")]
#[command(about = "CLI tool for managing ATS mux and devices", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Mux (dongle) commands
    Mux {
        /// Index of the mux to use (use 'mux list-devices' to see available muxes)
        #[arg(short, long)]
        device: Option<usize>,

        #[command(subcommand)]
        command: mux::MuxCommands,
    },
    /// Direct device commands (for lite/vm connected via USB)
    Device {
        /// Index of the device to use (use 'device list-devices' to see available devices)
        #[arg(short, long)]
        device: Option<usize>,

        #[command(subcommand)]
        command: device::DeviceCommands,
    },
    /// Create a manual bond between a dongle and a device
    Bond(bond::BondArgs),
    /// Accessory commands through the running hub
    Accessory {
        #[command(subcommand)]
        command: accessory::AccessoryCommands,
    },
    /// Live USB product inventory and supported hub-port power controls
    Devices,
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Commands::Mux { device, command } => mux::handle_command(device, command).await,
        Commands::Device { device, command } => device::handle_command(device, command).await,
        Commands::Bond(args) => bond::handle_bond(args).await,
        Commands::Accessory { command } => accessory::handle_command(command).await,
        Commands::Devices => devices::run(),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Error: {e:#?}");
            ExitCode::FAILURE
        }
    }
}
