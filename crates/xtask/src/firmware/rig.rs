//! `wake-lite1` and `off-lite1`: power a Lite1 on a test rig on and off through a
//! YKUSH3 port and the unit's SWD probe.
//!
//! A Lite1 that powers up on USB can wait in a charging state without starting USB,
//! with its network core held in reset. probe-rs cannot attach to the chip in
//! that state, so waking pulses the probe's nRESET line instead: the application
//! boots straight through after a pin reset. The probe needs nRESET wired to the
//! unit. The unit counts as booted once probe-rs can attach, which needs the
//! network core the application releases; a pulse that does not boot it is
//! repeated.
//!
//! A unit in the charging wait enters ship mode by itself once its port is off.
//! A booted unit keeps running on its battery, so powering off then sets the
//! application's pending ship-mode flag through the probe and resets the unit;
//! the application finds no USB power and enters ship mode. The unit counts as
//! off when the probe reads its supply below the nRF5340's minimum, or, on
//! probes that cannot measure it, when probe-rs fails to reach it several times
//! in a row.
//!
//! Both commands run `odyssey-cli` from `PATH`; `off-lite1` also runs `probe-rs`.

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use eros::Context as _;
use probe_rs::probe::DebugProbeSelector;
use probe_rs::probe::list::Lister;

use super::LITE1;
use crate::cmd;

#[cfg(test)]
mod tests;

/// nRF5340 application core POWER.GPREGRET[0], secure address.
const GPREGRET0: &str = "0x5000551C";
/// `GPREGRET_PENDING_SHIP` in firmware/atslite-common/src/power.rs.
const PENDING_SHIP: &str = "0x42";
/// The nRF5340's minimum supply voltage.
const MIN_TARGET_VOLTS: f32 = 1.7;
const RESET_PULSE: Duration = Duration::from_millis(50);
const POWER_TIMEOUT: Duration = Duration::from_secs(5);
const BOOT_TIMEOUT: Duration = Duration::from_secs(5);
const WAKE_PULSES: u32 = 3;
const SELF_OFF_TIMEOUT: Duration = Duration::from_secs(2);
const OFF_TIMEOUT: Duration = Duration::from_secs(10);
/// Failed reads in a row that count as the unit being off.
const OFF_READS: u32 = 3;
const RETRY: Duration = Duration::from_millis(250);

#[derive(clap::Args)]
pub(crate) struct RigArgs {
    /// The unit's probe as `VID:PID:SERIAL`, as `probe-rs list` prints it.
    #[arg(long)]
    probe: String,
    /// Serial of the YKUSH3 board the unit is plugged into.
    #[arg(long)]
    ykush: String,
    /// Physical YKUSH3 port, 1 to 3.
    #[arg(long)]
    port: u8,
}

pub(crate) fn wake_lite1(args: &RigArgs) -> eros::Result<()> {
    let selector = selector(args)?;
    set_port(args, true)?;
    wait_powered(args, &selector)?;
    for pulse in 1..=WAKE_PULSES {
        pulse_reset(args, &selector)?;
        if wait_booted(args)? {
            println!(
                "The unit on YKUSH3 {} port {} booted after nRESET pulse {pulse}",
                args.ykush, args.port
            );
            return Ok(());
        }
    }
    eros::bail!(
        "the unit did not boot after {WAKE_PULSES} nRESET pulses; probe {} cannot attach",
        args.probe
    )
}

pub(crate) fn off_lite1(args: &RigArgs) -> eros::Result<()> {
    let selector = selector(args)?;
    set_port(args, false)?;
    if wait_off(args, &selector, SELF_OFF_TIMEOUT)? {
        println!(
            "The unit on YKUSH3 {} port {} powered off when its port was cut",
            args.ykush, args.port
        );
        return Ok(());
    }
    if let Err(error) = probe_rs(args, &["write", "b32", GPREGRET0, PENDING_SHIP])? {
        eros::bail!(
            "probe {} cannot reach the unit, which is still powered: {error}",
            args.probe
        );
    }
    if let Err(error) = probe_rs(args, &["reset"])? {
        eros::bail!(
            "probe {} could not reset the unit after setting ship mode: {error}",
            args.probe
        );
    }
    if !wait_off(args, &selector, OFF_TIMEOUT)? {
        eros::bail!(
            "the unit is still powered {}s after its reset",
            OFF_TIMEOUT.as_secs()
        );
    }
    println!(
        "The unit on YKUSH3 {} port {} powered off after the probe set ship mode",
        args.ykush, args.port
    );
    Ok(())
}

fn wait_powered(args: &RigArgs, selector: &DebugProbeSelector) -> eros::Result<()> {
    let mut probe = open(args, selector)?;
    let deadline = Instant::now() + POWER_TIMEOUT;
    while let Some(volts) = probe
        .get_target_voltage()
        .context("could not read the target voltage")?
        .filter(|volts| *volts < MIN_TARGET_VOLTS)
    {
        if Instant::now() >= deadline {
            eros::bail!(
                "the unit is at {volts:.2} V {}s after power-on",
                POWER_TIMEOUT.as_secs()
            );
        }
        thread::sleep(RETRY);
    }
    Ok(())
}

fn pulse_reset(args: &RigArgs, selector: &DebugProbeSelector) -> eros::Result<()> {
    let mut probe = open(args, selector)?;
    probe
        .target_reset_assert()
        .context("could not assert nRESET")?;
    thread::sleep(RESET_PULSE);
    probe
        .target_reset_deassert()
        .context("could not release nRESET")?;
    Ok(())
}

fn wait_booted(args: &RigArgs) -> eros::Result<bool> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    loop {
        if probe_rs(args, &["read", "b32", GPREGRET0, "1"])?.is_ok() {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(RETRY);
    }
}

fn open(args: &RigArgs, selector: &DebugProbeSelector) -> eros::Result<probe_rs::probe::Probe> {
    Ok(Lister::new()
        .open(selector.clone())
        .with_context(|| format!("could not open probe {}", args.probe))?)
}

fn selector(args: &RigArgs) -> eros::Result<DebugProbeSelector> {
    Ok(args
        .probe
        .parse::<DebugProbeSelector>()
        .with_context(|| format!("invalid probe selector {}", args.probe))?)
}

/// Waits up to `timeout` for the unit to lose power and reports whether it did.
/// The probe is opened for each reading, so probe-rs can use it in between.
fn wait_off(
    args: &RigArgs,
    selector: &DebugProbeSelector,
    timeout: Duration,
) -> eros::Result<bool> {
    let deadline = Instant::now() + timeout;
    let mut failed_reads = 0;
    loop {
        let volts = open(args, selector)?
            .get_target_voltage()
            .context("could not read the target voltage")?;
        match volts {
            Some(volts) if volts < MIN_TARGET_VOLTS => return Ok(true),
            Some(_) => {}
            None => {
                if probe_rs(args, &["read", "b32", GPREGRET0, "1"])?.is_ok() {
                    failed_reads = 0;
                } else {
                    failed_reads += 1;
                    if failed_reads == OFF_READS {
                        return Ok(true);
                    }
                }
            }
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        thread::sleep(RETRY);
    }
}

fn set_port(args: &RigArgs, on: bool) -> eros::Result<()> {
    cmd::run(
        Command::new("odyssey-cli")
            .args(["devices", "power", "--ykush", &args.ykush, "--port"])
            .arg(args.port.to_string())
            .arg(if on { "on" } else { "off" }),
    )
}

/// Runs one probe-rs command against the unit. A unit without power fails the
/// command, returned as its stderr; a missing probe-rs is an error.
fn probe_rs(args: &RigArgs, command: &[&str]) -> eros::Result<Result<(), String>> {
    let output = Command::new("probe-rs")
        .args(command)
        .args(["--chip", LITE1.chip, "--probe", &args.probe])
        .stdout(Stdio::null())
        .output()
        .context("could not start probe-rs")?;
    if output.status.success() {
        Ok(Ok(()))
    } else {
        Ok(Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()))
    }
}
