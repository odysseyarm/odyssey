//! Finds the YKUSH3 boards among the listed USB devices and turns each socket into a port of
//! the inventory.

use std::collections::HashMap;

use eros::Context as _;
use odyssey_usb_power::topology::{device_location_parent, display_safe, format_location};
use odyssey_usb_power::ykush3;

use super::{Controller, Port};

pub(super) struct BoardPorts {
    pub serial: String,
    pub ports: Vec<Port>,
}

pub(super) fn controller_hubs(infos: &[nusb::DeviceInfo]) -> Vec<String> {
    infos
        .iter()
        .filter(|info| ykush3::is_controller(info))
        .filter_map(|info| parent_location(&format_location(info)))
        .collect()
}

pub(super) fn discover(infos: &[nusb::DeviceInfo]) -> (Vec<BoardPorts>, Vec<String>) {
    let controllers = infos
        .iter()
        .filter(|info| ykush3::is_controller(info))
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
    let mut states = [None; 3];
    let mut errors = Vec::new();
    for (index, result) in ykush3::read_ports(info)?.into_iter().enumerate() {
        let number = index + 1;
        match result {
            Ok(state) => states[index] = Some(state),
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

fn parent_location(location: &str) -> Option<String> {
    device_location_parent(location).map(|(parent, _)| parent)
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
    fn duplicate_and_missing_serials_cannot_identify_controller() {
        let counts = serial_counts([Some("same"), Some("same"), None, Some("")]);
        assert_eq!(counts.get("same"), Some(&2));
        assert!(!counts.contains_key(""));
        assert!(!counts.contains_key("absent"));
    }
}
