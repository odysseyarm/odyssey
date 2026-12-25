//! Records the device's report streams to a file that `odyssey-playback`
//! can read (see `odyssey_playback` for the layout).

#![expect(
    clippy::print_stderr,
    reason = "command-line tool: stderr is its interface"
)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::UNIX_EPOCH;

use clap::Parser;
use eros::{Context as _, Result};
use nusb::DeviceInfo;
use odyssey_playback::encode_recording;
use odyssey_protocol::v1::{TransportMode, UnitMsg};
use odyssey_usb::device::{MarkerReport, MotionReport, VmDevice};
use tokio::sync::mpsc::{self, Sender};
use tokio_stream::StreamExt as _;

/// Nordic Semiconductor's USB vendor id.
const NORDIC_VENDOR_ID: u16 = 0x1915;
/// Product ids of the devices that can be recorded.
const RECORDABLE_PRODUCT_IDS: [u16; 3] = [0x520F, 0x5210, 0x5211];

/// Capacity of the channel carrying "Enter was pressed" events.
const STDIN_EVENT_CAPACITY: usize = 50;

#[derive(Parser)]
#[command(about = "Record a USB device's reports for odyssey-playback")]
struct Args {
    /// Output recording file.
    output: PathBuf,
}

async fn get_devices() -> Result<Vec<DeviceInfo>> {
    let devices = nusb::list_devices()
        .await
        .context("failed to list USB devices")?;

    let mut filtered = Vec::new();
    for info in devices.into_iter().filter(|info| {
        info.vendor_id() == NORDIC_VENDOR_ID && RECORDABLE_PRODUCT_IDS.contains(&info.product_id())
    }) {
        match VmDevice::probe_transport_mode(&info).await {
            Ok(TransportMode::Usb) => filtered.push(info),
            Ok(mode) => eprintln!(
                "Skipping {:04x}:{:04x} - transport mode {:?}",
                info.vendor_id(),
                info.product_id(),
                mode
            ),
            Err(e) => eprintln!(
                "Skipping {:04x}:{:04x} - failed to probe mode: {e}",
                info.vendor_id(),
                info.product_id()
            ),
        }
    }

    Ok(filtered)
}

/// Sends one event per line read from stdin. Runs on its own thread because
/// stdin reads block.
fn stdin_thread(sender: &Sender<()>) {
    loop {
        match std::io::stdin().read_line(&mut String::new()) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) => {
                eprintln!("Failed to read stdin: {e}");
                return;
            }
        }
        if sender.blocking_send(()).is_err() {
            return;
        }
    }
}

/// Records reports, each stamped with the wall-clock time it arrived, until
/// Enter is pressed again.
async fn record_reports(
    device: &VmDevice,
    stdin_line: &mut mpsc::Receiver<()>,
) -> Result<Vec<(u128, UnitMsg)>> {
    let imu_stream = device
        .stream_motion()
        .await
        .context("failed to start IMU stream")?
        .map(|motion| match motion {
            MotionReport::Mean(report) => UnitMsg::ImuReport(report),
            MotionReport::Samples(batch) => UnitMsg::ImuBatch(batch),
        });
    let markers_stream = device
        .stream_marker_reports()
        .await
        .context("failed to start markers stream")?
        .map(|report| match report {
            MarkerReport::Current(report) => UnitMsg::MarkersReport(report),
            MarkerReport::Legacy(report) => UnitMsg::LegacyCombinedMarkersReport(report),
        });
    let impact_stream = device
        .stream_impact()
        .await
        .context("failed to start impact stream")?
        .map(UnitMsg::ImpactReport);
    let mut merged_stream = imu_stream.merge(markers_stream).merge(impact_stream);

    let mut reports = vec![];
    loop {
        tokio::select! {
            _ = stdin_line.recv() => break,
            report = merged_stream.next() => {
                let report = report.context("device report streams ended while recording")?;
                let timestamp = std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .context("cannot record reports before the Unix epoch")?
                    .as_millis();
                reports.push((timestamp, report));
            }
        }
    }
    Ok(reports)
}

async fn run(output_path: &std::path::Path) -> Result<()> {
    let devices = get_devices().await?;
    if devices.len() > 1 {
        eprintln!("Multiple devices found, using first one");
    }
    let device_info = devices
        .into_iter()
        .next()
        .context("No device in USB mode found, please connect one")?;

    eprintln!("Connecting to device");
    let device = VmDevice::connect_usb(device_info)
        .await
        .context("failed to connect to device")?
        .into_device()
        .map_err(|error| eros::error!("{error}"))?;
    eprintln!("Connected");

    // The recording header states this build's schema, so the unit must speak it.
    if let Some(mismatch) = device.schema_mismatch() {
        eros::bail!(
            "device data schema {:02x?} differs from this build's {:02x?}; update the device or this tool",
            mismatch.unit,
            mismatch.host
        );
    }

    let general_config = device
        .read_all_config()
        .await
        .context("failed to read config")?;
    eprintln!("Successfully read config");

    let (snd, mut stdin_line) = mpsc::channel(STDIN_EVENT_CAPACITY);
    std::thread::spawn(move || stdin_thread(&snd));
    eprintln!("Press enter to start recording");

    stdin_line
        .recv()
        .await
        .context("stdin closed before recording started")?;
    eprintln!("Press enter to stop recording");

    let reports = record_reports(&device, &mut stdin_line).await?;
    let bytes =
        encode_recording(&general_config, &reports).context("failed to encode recording")?;

    eprintln!("Saving to {}", output_path.display());
    std::fs::write(output_path, &bytes)
        .with_context(|| format!("failed to write {}", output_path.display()))?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args.output).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e:#?}");
            ExitCode::FAILURE
        }
    }
}
