//! Records the device's report streams to a file that `odyssey-playback`
//! can read (see `odyssey_playback` for the layout).

#![expect(
    clippy::print_stderr,
    reason = "command-line tool: stderr is its interface"
)]

use std::io::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::UNIX_EPOCH;

use clap::Parser;
use eros::{Context as _, Result};
use odyssey_playback::encode_recording;
use odyssey_protocol::v1::UnitMsg;
use odyssey_usb::device::{MarkerReport, MotionReport, Report, StreamKind, VmDevice};
use odyssey_vision_tool::usb_trackers;
use tokio::sync::mpsc::{self, Sender};
use tokio_stream::StreamExt as _;

/// Capacity of the channel carrying "Enter was pressed" events.
const STDIN_EVENT_CAPACITY: usize = 50;

#[derive(Parser)]
#[command(about = "Record a USB device's reports for odyssey-playback")]
struct Args {
    /// Output recording file.
    output: PathBuf,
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

/// The message that `report` came in, except that the markers are always the dense form.
fn message(report: Report) -> UnitMsg {
    match report {
        Report::Markers(MarkerReport::Current(report)) => UnitMsg::MarkersReport(report),
        Report::Markers(MarkerReport::Legacy(report)) => {
            UnitMsg::LegacyCombinedMarkersReport(report)
        }
        Report::Motion(MotionReport::Mean(report)) => UnitMsg::ImuReport(report),
        Report::Motion(MotionReport::Samples(batch)) => UnitMsg::ImuBatch(batch),
        Report::Impact(report) => UnitMsg::ImpactReport(report),
        Report::Battery(report) => UnitMsg::BatteryReport(report),
        Report::Spots(report) => UnitMsg::SpotsReport(report),
    }
}

/// Adds reports to `reports` in the order the device sent them, each stamped with the
/// wall-clock time it arrived, until Enter is pressed again. After an error, `reports` holds
/// what came before it.
async fn record_reports(
    device: &VmDevice,
    stdin_line: &mut mpsc::Receiver<()>,
    reports: &mut Vec<(u128, UnitMsg)>,
) -> Result<()> {
    let kinds = [StreamKind::Imu, StreamKind::Markers, StreamKind::Impact];
    let (mut transfers, mut failed) = device.stream_reports(&kinds).await;
    if let Some((kind, error)) = failed.pop() {
        eros::bail!("failed to start {kind:?} stream: {error}");
    }

    loop {
        tokio::select! {
            _ = stdin_line.recv() => return Ok(()),
            transfer = transfers.next() => {
                let transfer = transfer.context("device report streams ended while recording")?;
                let timestamp = std::time::SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .context("cannot record reports before the Unix epoch")?
                    .as_millis();
                reports.extend(transfer.into_iter().map(|report| (timestamp, message(report))));
            }
        }
    }
}

/// Replaces the content of a file. A pipe has none to replace and just gets the bytes.
fn save(output: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    if output.metadata()?.is_file() {
        output.set_len(0)?;
    }
    output.write_all(bytes)
}

async fn run(output_path: &std::path::Path) -> Result<()> {
    let devices = usb_trackers(|skipped| eprintln!("Skipping {skipped}")).await?;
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

    // Before the recording, so that a path that can't be written costs nobody a recording. An
    // older file there keeps its content until the new recording is done.
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(output_path)
        .with_context(|| format!("failed to open {}", output_path.display()))?;

    let (snd, mut stdin_line) = mpsc::channel(STDIN_EVENT_CAPACITY);
    std::thread::spawn(move || stdin_thread(&snd));
    eprintln!("Press enter to start recording");

    stdin_line
        .recv()
        .await
        .context("stdin closed before recording started")?;
    eprintln!("Press enter to stop recording");

    let mut reports = vec![];
    let ended = record_reports(&device, &mut stdin_line, &mut reports).await;
    if ended.is_ok() || !reports.is_empty() {
        let bytes =
            encode_recording(&general_config, &reports).context("failed to encode recording")?;
        eprintln!(
            "Saving {} reports to {}",
            reports.len(),
            output_path.display()
        );
        save(&mut output, &bytes)
            .with_context(|| format!("failed to write {}", output_path.display()))?;
    }
    ended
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
