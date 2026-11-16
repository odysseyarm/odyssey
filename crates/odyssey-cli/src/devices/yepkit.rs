use std::collections::HashMap;
use std::time::Duration;

use eros::Context as _;
use nusb::MaybeFuture as _;
use nusb::transfer::{Buffer, In, Interrupt, Out};

use super::{Controller, Port, display_safe, format_location};

// Packet bytes and 64-byte framing follow Yepkit/ykush b402f5a8 src/ykush3/ykush3.cpp and src/yk_usb_device.cpp.

const VID: u16 = 0x04d8;
const PID: u16 = 0xf11b;
const TIMEOUT: Duration = Duration::from_secs(5);
pub(super) struct BoardPorts {
    pub serial: String,
    pub ports: Vec<Port>,
}

pub(super) fn controller_hubs(infos: &[nusb::DeviceInfo]) -> Vec<String> {
    infos
        .iter()
        .filter(|info| info.vendor_id() == VID && info.product_id() == PID)
        .filter_map(|info| parent_location(&format_location(info)))
        .collect()
}

pub(super) fn discover(infos: &[nusb::DeviceInfo]) -> (Vec<BoardPorts>, Vec<String>) {
    let controllers = infos
        .iter()
        .filter(|info| info.vendor_id() == VID && info.product_id() == PID)
        .collect::<Vec<_>>();
    let serial_counts = serial_counts(controllers.iter().map(|info| info.serial_number()));
    let mut boards = Vec::new();
    let mut errors = Vec::new();
    for info in controllers {
        let serial = info.serial_number().filter(|serial| !serial.is_empty());
        let Some(serial) = serial else {
            errors.push("YKUSH3 controller has no serial identity".to_owned());
            continue;
        };
        if display_safe(serial) != serial {
            errors.push("YKUSH3 controller has unsafe serial identity".to_owned());
            continue;
        }
        if serial_counts.get(serial).copied().unwrap_or_default() != 1 {
            errors.push(display_safe(&format!(
                "YKUSH3 serial {serial} is ambiguous"
            )));
            continue;
        }
        match read_board(info, serial) {
            Ok((board, failures)) => {
                boards.push(board);
                errors.extend(failures);
            }
            Err(error) => {
                errors.push(display_safe(&format!("YKUSH3 {serial}: {error:#}")));
                if let Some(board) = unknown_board(info, serial) {
                    boards.push(board);
                }
            }
        }
    }
    boards.sort_by(|left, right| left.serial.cmp(&right.serial));
    (boards, errors)
}

fn serial_counts<'a>(
    serials: impl IntoIterator<Item = Option<&'a str>>,
) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for serial in serials
        .into_iter()
        .flatten()
        .filter(|serial| !serial.is_empty())
    {
        *counts.entry(serial).or_insert(0) += 1;
    }
    counts
}

fn unknown_board(info: &nusb::DeviceInfo, serial: &str) -> Option<BoardPorts> {
    let location = format_location(info);
    let hub = parent_location(&location)?;
    Some(BoardPorts {
        serial: serial.to_owned(),
        ports: make_ports(serial, &hub, [None; 3]),
    })
}

fn make_ports(serial: &str, hub: &str, states: [Option<bool>; 3]) -> Vec<Port> {
    states
        .into_iter()
        .enumerate()
        .map(|(index, reported_power)| {
            let number = index as u8 + 1;
            Port {
                hub: hub.to_owned(),
                controller: Controller::Ykush3 {
                    serial: serial.to_owned(),
                },
                number,
                reported_power,
                description: format!(
                    "YKUSH3 {serial} port {number}: {}",
                    reported_power.map_or("unknown", |state| if state { "on" } else { "off" })
                ),
            }
        })
        .collect()
}

fn read_board(info: &nusb::DeviceInfo, serial: &str) -> eros::Result<(BoardPorts, Vec<String>)> {
    let location = format_location(info);
    let hub = parent_location(&location).context("invalid USB topology")?;
    let (mut output, mut input) = open_for_command(info)?;
    let mut states = [None; 3];
    let mut errors = Vec::new();
    for number in 1..=3 {
        match status_report(&mut output, &mut input, number) {
            Ok(state) => states[usize::from(number - 1)] = Some(state),
            Err(error) => errors.push(display_safe(&format!(
                "YKUSH3 {serial} port {number}: {error:#}"
            ))),
        }
    }
    Ok((
        BoardPorts {
            serial: serial.to_owned(),
            ports: make_ports(serial, &hub, states),
        },
        errors,
    ))
}

pub(super) fn set_power(serial: &str, hub: &str, port: u8, on: bool) -> eros::Result<()> {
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

pub(super) fn set_all_power(serial: &str, hub: &str, on: bool) -> eros::Result<()> {
    let (mut output, mut input) = open_target(serial, hub)?;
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
    hub: &str,
) -> eros::Result<(
    nusb::Endpoint<Interrupt, Out>,
    nusb::Endpoint<Interrupt, In>,
)> {
    if display_safe(serial) != serial || serial.is_empty() {
        eros::bail!("invalid YKUSH3 serial identity");
    }
    let listed = nusb::list_devices()
        .wait()
        .context("re-enumerating YKUSH3 controllers")?
        .collect::<Vec<_>>();
    let mut matches = listed.iter().filter(|info| {
        info.vendor_id() == VID && info.product_id() == PID && info.serial_number() == Some(serial)
    });
    let info = matches.next().context("YKUSH3 serial not present")?;
    if matches.next().is_some() {
        eros::bail!("YKUSH3 serial is ambiguous");
    }
    if parent_location(&format_location(info)).as_deref() != Some(hub) {
        eros::bail!("YKUSH3 topology changed; refusing power command");
    }
    open_for_command(info)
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

fn parent_location(location: &str) -> Option<String> {
    super::device_location_parent(location).map(|(parent, _)| parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_controller_parent_topology() {
        assert_eq!(parent_location("3-4.4").as_deref(), Some("3-4"));
        assert_eq!(parent_location("3-4").as_deref(), Some("3"));
        assert_eq!(parent_location("3-3.4").as_deref(), Some("3-3"));
        assert_eq!(parent_location("3").as_deref(), None);
    }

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
    fn duplicate_and_missing_serials_cannot_identify_controller() {
        let counts = serial_counts([Some("same"), Some("same"), None, Some("")]);
        assert_eq!(counts.get("same"), Some(&2));
        assert!(!counts.contains_key(""));
        assert!(!counts.contains_key("absent"));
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
