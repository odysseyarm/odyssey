#![cfg(target_os = "linux")]

use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::{env, fs};

use expect_test::expect;

use super::*;

#[test]
#[ignore = "requires an assigned Lite1, a voltage-sensing probe, YKUSH3, and ODYSSEY_RIG_* variables"]
fn power_cycle_preserves_usb_boot_and_ship_mode() -> eros::Result<()> {
    let args = RigArgs {
        probe: env::var("ODYSSEY_RIG_PROBE")?,
        ykush: env::var("ODYSSEY_RIG_YKUSH")?,
        port: env::var("ODYSSEY_RIG_PORT")?.parse()?,
    };
    eros::ensure!((1..=3).contains(&args.port), "rig port must be 1 to 3");
    let usb_path = PathBuf::from(env::var("ODYSSEY_RIG_USB_PATH")?);
    eros::ensure!(
        usb_path.parent() == Some(Path::new("/sys/bus/usb/devices"))
            && usb_path.file_name().is_some(),
        "rig USB path must name one device in /sys/bus/usb/devices"
    );
    let selector = selector(&args)?;
    let mut transcript = String::new();
    record(
        &args,
        &selector,
        &usb_path,
        "initial",
        "1915:5211",
        &mut transcript,
    )?;

    let result = (|| -> eros::Result<()> {
        off_lite1(&args)?;
        record(
            &args,
            &selector,
            &usb_path,
            "off",
            "absent",
            &mut transcript,
        )?;
        wake_lite1(&args)?;
        record(
            &args,
            &selector,
            &usb_path,
            "wake",
            "1915:5211",
            &mut transcript,
        )?;
        off_lite1(&args)?;
        off_lite1(&args)?;
        record(
            &args,
            &selector,
            &usb_path,
            "off twice",
            "absent",
            &mut transcript,
        )?;
        Ok(())
    })();
    let restore = wake_lite1(&args);
    if let Err(error) = restore {
        return Err(error).with_context(|| {
            format!(
                "could not restore the unit to its initial powered state; test result: {result:?}"
            )
        });
    }
    result?;
    record(
        &args,
        &selector,
        &usb_path,
        "wake again",
        "1915:5211",
        &mut transcript,
    )?;

    expect![["
        initial: USB=1915:5211, VTref=powered
        off: USB=absent, VTref=below 0.1 V
        wake: USB=1915:5211, VTref=powered
        off twice: USB=absent, VTref=below 0.1 V
        wake again: USB=1915:5211, VTref=powered
    "]]
    .assert_eq(&transcript);
    Ok(())
}

fn record(
    args: &RigArgs,
    selector: &DebugProbeSelector,
    usb_path: &Path,
    step: &str,
    expected_usb: &str,
    transcript: &mut String,
) -> eros::Result<()> {
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let usb = loop {
        let observed = usb_identity(usb_path)?;
        if observed == expected_usb {
            break observed;
        }
        eros::ensure!(
            Instant::now() < deadline,
            "{step}: USB expected {expected_usb}, observed {observed} at {}",
            usb_path.display()
        );
        thread::sleep(RETRY);
    };
    let volts = open(args, selector)?
        .get_target_voltage()?
        .ok_or_else(|| eros::error!("this test requires a voltage-sensing probe"))?;
    eros::ensure!(volts.is_finite(), "{step}: invalid target voltage {volts}");
    let supply = if volts < 0.1 {
        "below 0.1 V".to_owned()
    } else if volts >= MIN_TARGET_VOLTS {
        "powered".to_owned()
    } else {
        format!("{volts:.3} V")
    };
    writeln!(transcript, "{step}: USB={usb}, VTref={supply}")?;
    Ok(())
}

fn usb_identity(path: &Path) -> eros::Result<String> {
    let vendor = match fs::read_to_string(path.join("idVendor")) {
        Ok(vendor) => vendor,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok("absent".to_owned()),
        Err(error) => return Err(error.into()),
    };
    let product = fs::read_to_string(path.join("idProduct"))?;
    Ok(format!("{}:{}", vendor.trim(), product.trim()))
}
