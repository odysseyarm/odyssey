//! The YKUSH3 controller: its HID interface, per-socket power commands and status readback.
//!
//! Packet bytes and the 64-byte report framing follow `Yepkit/ykush` at b402f5a8,
//! `src/ykush3/ykush3.cpp` and `src/yk_usb_device.cpp`.

use std::time::Duration;

use eros::Context as _;
use nusb::MaybeFuture as _;
use nusb::transfer::{Buffer, In, Interrupt, Out};

use crate::topology::{device_location_parent, display_safe, format_location};

const VID: u16 = 0x04d8;
const PID: u16 = 0xf11b;
const TIMEOUT: Duration = Duration::from_secs(5);

pub fn is_controller(info: &nusb::DeviceInfo) -> bool {
    info.vendor_id() == VID && info.product_id() == PID
}

/// YKUSH3 labels its sockets in reverse USB hub order.
pub fn usb_port_number(physical: u8) -> Option<u8> {
    (1..=3).contains(&physical).then(|| 4 - physical)
}

/// Reads the power state of the three sockets, each on its own so a failed reply does not
/// hide the other two.
///
/// # Errors
/// Returns an error if the board cannot be opened, or a per-port error for a bad report.
pub fn read_ports(info: &nusb::DeviceInfo) -> eros::Result<[eros::Result<bool>; 3]> {
    eros::ensure!(is_controller(info), "not a YKUSH3 controller");
    let (mut output, mut input) = open_for_command(info)?;
    Ok([1, 2, 3].map(|port| status_report(&mut output, &mut input, port)))
}

/// Switches one physical socket. Pass the observed hub path to reject a moved board.
///
/// # Errors
/// Returns an error if the target is ambiguous, the socket is invalid, a USB transfer fails,
/// or the readback does not show the requested state.
pub fn set_power(serial: &str, hub: Option<&str>, port: u8, on: bool) -> eros::Result<()> {
    if !(1..=3).contains(&port) {
        eros::bail!("YKUSH3 port must be 1, 2, or 3");
    }
    let (mut output, mut input) = open_target(serial, hub)?;
    let _ = status_report(&mut output, &mut input, port)?;
    let command = port_command(port, if on { 0x10 } else { 0x00 })?;
    transact(&mut output, &mut input, &command)
        .context("sending YKUSH3 power command; state may have changed")?;
    if status_report(&mut output, &mut input, port)
        .context("verifying YKUSH3 power state; state may have changed")?
        != on
    {
        eros::bail!("YKUSH3 did not report requested state; state may have changed");
    }
    Ok(())
}

/// Switches all three ports with one command and checks each result.
///
/// # Errors
/// Returns an error if the controller moved, its identity is ambiguous, or a USB report fails.
pub fn set_all_power(serial: &str, hub: &str, on: bool) -> eros::Result<()> {
    let (mut output, mut input) = open_target(serial, Some(hub))?;
    set_all_reports(on, |command| transact(&mut output, &mut input, command))
}

fn set_all_reports(
    on: bool,
    mut exchange: impl FnMut(&[u8; 64]) -> eros::Result<[u8; 64]>,
) -> eros::Result<()> {
    let mut command = [0; 64];
    command[0] = if on { 0x1a } else { 0x0a };
    command[1] = command[0];
    let reply = exchange(&command)
        .context("sending YKUSH3 native all-port command; all ports may have changed")?;
    if reply[0] != 0x01 || reply[1] != command[0] {
        eros::bail!("invalid YKUSH3 all-port acknowledgement; all ports may have changed");
    }
    for port in 1..=3 {
        let reply = exchange(&port_command(port, 0x20)?)
            .context("verifying YKUSH3 all-port state; all ports may have changed")?;
        if reply[0] != 0x01 || decode_status(port, reply[1]) != Some(on) {
            eros::bail!(
                "YKUSH3 port {port} did not report requested state; all ports may have changed"
            );
        }
    }
    Ok(())
}

fn open_target(
    serial: &str,
    hub: Option<&str>,
) -> eros::Result<(
    nusb::Endpoint<Interrupt, Out>,
    nusb::Endpoint<Interrupt, In>,
)> {
    if display_safe(serial) != serial || serial.is_empty() {
        eros::bail!("invalid YKUSH3 serial identity");
    }
    let mut matches = nusb::list_devices()
        .wait()
        .context("re-enumerating YKUSH3 controllers")?
        .filter(|info| is_controller(info) && info.serial_number() == Some(serial));
    let info = matches.next().context("YKUSH3 serial not present")?;
    if matches.next().is_some() {
        eros::bail!("YKUSH3 serial is ambiguous");
    }
    let (parent, _) =
        device_location_parent(&format_location(&info)).context("invalid USB topology")?;
    if hub.is_some_and(|expected| expected != parent) {
        eros::bail!("YKUSH3 topology changed; refusing power command");
    }
    open_for_command(&info)
}

fn open_for_command(
    info: &nusb::DeviceInfo,
) -> eros::Result<(
    nusb::Endpoint<Interrupt, Out>,
    nusb::Endpoint<Interrupt, In>,
)> {
    let device = info.open().wait().context("opening YKUSH3 controller")?;
    let (interface_number, output_address, input_address) = hid_endpoints(&device)?;
    let interface = device
        .detach_and_claim_interface(interface_number)
        .wait()
        .context("claiming exact YKUSH3 HID interface")?;
    Ok((
        interface
            .endpoint::<Interrupt, Out>(output_address)
            .context("opening YKUSH3 HID OUT endpoint")?,
        interface
            .endpoint::<Interrupt, In>(input_address)
            .context("opening YKUSH3 HID IN endpoint")?,
    ))
}

fn hid_endpoints(device: &nusb::Device) -> eros::Result<(u8, u8, u8)> {
    let configuration = device
        .active_configuration()
        .context("reading active YKUSH3 configuration")?;
    let mut candidates = configuration
        .interface_alt_settings()
        .filter_map(|interface| {
            if interface.class() != 0x03 || interface.alternate_setting() != 0 {
                return None;
            }
            let mut inputs = interface.endpoints().filter(|endpoint| {
                endpoint.transfer_type() == nusb::descriptors::TransferType::Interrupt
                    && endpoint.direction() == nusb::transfer::Direction::In
            });
            let input = inputs.next()?.address();
            if inputs.next().is_some() {
                return None;
            }
            let mut outputs = interface.endpoints().filter(|endpoint| {
                endpoint.transfer_type() == nusb::descriptors::TransferType::Interrupt
                    && endpoint.direction() == nusb::transfer::Direction::Out
            });
            let output = outputs.next()?.address();
            if outputs.next().is_some() {
                return None;
            }
            Some((interface.interface_number(), output, input))
        });
    let endpoints = candidates
        .next()
        .context("no unique YKUSH3 HID interface with one interrupt IN and OUT endpoint")?;
    if candidates.next().is_some() {
        eros::bail!("multiple YKUSH3 HID interfaces found");
    }
    Ok(endpoints)
}

fn status_report(
    output: &mut nusb::Endpoint<Interrupt, Out>,
    input: &mut nusb::Endpoint<Interrupt, In>,
    port: u8,
) -> eros::Result<bool> {
    let command = port_command(port, 0x20)?;
    let response = transact(output, input, &command)?;
    match decode_status(port, response[1]) {
        Some(status) => Ok(status),
        None => eros::bail!(
            "invalid YKUSH3 status reply for port {port}: {:#04x}",
            response[1]
        ),
    }
}

fn port_command(port: u8, opcode: u8) -> eros::Result<[u8; 64]> {
    if !(1..=3).contains(&port) {
        eros::bail!("YKUSH3 port must be 1, 2, or 3");
    }
    let mut command = [0; 64];
    command[0] = opcode | port;
    Ok(command)
}

fn decode_status(port: u8, status: u8) -> Option<bool> {
    match status {
        0x01..=0x03 if status == port => Some(false),
        0x11..=0x13 if status == (0x10 | port) => Some(true),
        _ => None,
    }
}

fn transact(
    output: &mut nusb::Endpoint<Interrupt, Out>,
    input: &mut nusb::Endpoint<Interrupt, In>,
    command: &[u8; 64],
) -> eros::Result<[u8; 64]> {
    let completion = output.transfer_blocking(Buffer::from(command.as_slice()), TIMEOUT);
    completion.status.context("sending YKUSH3 HID report")?;
    if completion.actual_len != 64 {
        eros::bail!("short YKUSH3 HID write: {} bytes", completion.actual_len);
    }
    let completion = input.transfer_blocking(Buffer::new(64), TIMEOUT);
    completion.status.context("receiving YKUSH3 HID report")?;
    if completion.actual_len != 64 {
        eros::bail!(
            "truncated YKUSH3 HID reply: {} bytes",
            completion.actual_len
        );
    }
    report(&completion.buffer)
}

fn report(bytes: &[u8]) -> eros::Result<[u8; 64]> {
    if bytes.len() != 64 {
        eros::bail!("invalid YKUSH3 HID report length: {}", bytes.len());
    }
    let mut response = [0; 64];
    response.copy_from_slice(bytes);
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reply_rejects_wrong_port_and_unknown_state() {
        assert_eq!(decode_status(1, 1), Some(false));
        assert_eq!(decode_status(1, 0x11), Some(true));
        assert_eq!(decode_status(2, 0x11), None);
        assert_eq!(decode_status(2, 0), None);
    }

    #[test]
    fn commands_restrict_user_ports_and_encode_expected_opcode() {
        assert_eq!(port_command(1, 0x20).unwrap()[0], 0x21);
        assert_eq!(port_command(3, 0x10).unwrap()[0], 0x13);
        port_command(0, 0x20).unwrap_err();
        port_command(4, 0x20).unwrap_err();
    }

    #[test]
    fn report_requires_full_64_byte_payload() {
        report(&[0; 63]).unwrap_err();
        report(&[0; 65]).unwrap_err();
    }

    #[test]
    fn native_all_command_is_one_write_followed_by_three_status_reads() {
        for on in [false, true] {
            let opcode = if on { 0x1a } else { 0x0a };
            let mut commands = Vec::new();
            set_all_reports(on, |command| {
                commands.push(*command);
                let mut reply = [0; 64];
                reply[0] = 0x01;
                reply[1] = if command[0] == opcode {
                    assert_eq!(command[1], opcode);
                    opcode
                } else {
                    (command[0] & 0x0f) | if on { 0x10 } else { 0 }
                };
                Ok(reply)
            })
            .unwrap();
            assert_eq!(
                commands
                    .iter()
                    .map(|command| command[0])
                    .collect::<Vec<_>>(),
                [opcode, 0x21, 0x22, 0x23]
            );
        }
    }

    #[test]
    fn native_all_requires_acknowledgement_and_every_port_readback() {
        for failure in [0, 1, 2, 3] {
            let mut index = 0;
            let result = set_all_reports(true, |command| {
                let mut reply = [0; 64];
                reply[0] = 0x01;
                reply[1] = if index == 0 { command[0] } else { 0x10 | index };
                if index == failure {
                    reply[1] = 0;
                }
                index += 1;
                Ok(reply)
            });
            result.unwrap_err();
            assert_eq!(
                index,
                failure + 1,
                "failure at acknowledgement/status index {failure}"
            );
        }
    }
}
