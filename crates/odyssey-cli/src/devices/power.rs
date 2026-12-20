//! Power actions of the `devices` console: switching one port, or every port of the selected
//! YKUSH3 boards.
//!
//! A fresh scan checks the targets before a port is switched off and before any board-wide
//! switch.

use super::backend::{self, Controller, Inventory};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PowerRequest {
    pub controller: Controller,
    pub hub: String,
    pub port: u8,
    pub on: bool,
    pub historical: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PowerAction {
    Single(PowerRequest),
    All(Vec<PowerRequest>),
}

impl PowerAction {
    pub(super) fn requests(&self) -> &[PowerRequest] {
        match self {
            Self::Single(request) => std::slice::from_ref(request),
            Self::All(requests) => requests,
        }
    }
}

pub(super) fn execute(action: PowerAction) -> String {
    match action {
        PowerAction::Single(request) => {
            let result = (|| {
                if !request.on {
                    let inventory = backend::scan()?;
                    eros::ensure!(
                        inventory.ports.iter().any(|port| {
                            port.controller == request.controller
                                && port.hub == request.hub
                                && port.number == request.port
                                && port.reported_power.is_some()
                        }),
                        "Power target is missing, stale, or has unknown state"
                    );
                    backend::prepare_power_off(
                        &request.controller,
                        &request.hub,
                        Some(request.port),
                    )?;
                }
                backend::set_power(&request.controller, &request.hub, request.port, request.on)
            })();
            match result {
                Ok(()) => format!(
                    "{} {} (USB hub {}) port {}: switch state reported {}. Refreshing...",
                    backend::controller_label(&request.controller),
                    backend::controller_identity(&request.controller, &request.hub),
                    request.hub,
                    request.port,
                    state(request.on)
                ),
                Err(error) => format!(
                    "Power operation failed for {} {} (USB hub {}) port {}: {error:#?}",
                    backend::controller_label(&request.controller),
                    backend::controller_identity(&request.controller, &request.hub),
                    request.hub,
                    request.port
                ),
            }
        }
        PowerAction::All(requests) => execute_all(&requests, backend::scan, |request| {
            if !request.on {
                backend::prepare_power_off(&request.controller, &request.hub, None)?;
            }
            backend::set_all_power(&request.controller, &request.hub, request.on)
        }),
    }
}

fn execute_all(
    requests: &[PowerRequest],
    scan: impl FnOnce() -> eros::Result<Inventory>,
    mut set_all_power: impl FnMut(&PowerRequest) -> eros::Result<()>,
) -> String {
    let Some(on) = requests.first().map(|request| request.on) else {
        return "Power operation refused: no ports selected".to_owned();
    };
    if requests.iter().any(|request| request.on != on) {
        return "Power operation refused: batch contains mixed requested states".to_owned();
    }
    let inventory = match scan() {
        Ok(inventory) => inventory,
        Err(error) => {
            return format!("Power operation refused: USB preflight scan failed: {error:#?}");
        }
    };
    if let Err(error) = validate_targets(requests, &inventory) {
        return format!("Power operation refused: {error:#?}");
    }

    let mut completed = 0;
    for (index, request) in requests.iter().enumerate() {
        if requests[..index]
            .iter()
            .any(|earlier| same_board(earlier, request))
        {
            continue;
        }
        if let Err(error) = set_all_power(request) {
            return format!(
                "Power operation failed after {completed} verified ports; {} {} (USB hub {}) all ports may have changed state: {error:#?}. Remaining boards were not attempted.",
                backend::controller_label(&request.controller),
                backend::controller_identity(&request.controller, &request.hub),
                request.hub,
            );
        }
        completed += 3;
    }
    format!(
        "Verified {completed} ports report switch state {} using native board commands.",
        state(on)
    )
}

fn validate_targets(requests: &[PowerRequest], inventory: &Inventory) -> eros::Result<()> {
    for request in requests {
        let mut matches = inventory.ports.iter().filter(|port| {
            port.controller == request.controller
                && port.hub == request.hub
                && port.number == request.port
        });
        let first = matches.next();
        let ambiguous = matches.next().is_some();
        let reason = if ambiguous {
            Some("is ambiguous")
        } else {
            match first {
                None => Some("is missing or stale"),
                Some(port) if port.reported_power.is_none() => Some("has unknown state"),
                Some(_) => None,
            }
        };
        if let Some(reason) = reason {
            eros::bail!(
                "{} {} (USB hub {}) port {} {reason}",
                backend::controller_label(&request.controller),
                backend::controller_identity(&request.controller, &request.hub),
                request.hub,
                request.port,
            );
        }
    }
    for (index, request) in requests.iter().enumerate() {
        if requests[..index]
            .iter()
            .any(|earlier| same_board(earlier, request))
        {
            continue;
        }
        if !matches!(&request.controller, Controller::Ykush3 { .. }) {
            eros::bail!("Native all-port commands support YKUSH3 controllers only");
        }
        let mut mask = 0u8;
        for target in requests.iter().filter(|target| same_board(target, request)) {
            if !(1..=3).contains(&target.port) {
                eros::bail!("Invalid YKUSH3 downstream port in native all-port request");
            }
            let bit = 1 << (target.port - 1);
            if mask & bit != 0 {
                eros::bail!("Duplicate YKUSH3 target in native all-port request");
            }
            mask |= bit;
        }
        if mask != 0b111 {
            eros::bail!(
                "Native YKUSH3 all-port commands require the complete ports 1, 2, 3 target set"
            );
        }
    }
    Ok(())
}

fn same_board(left: &PowerRequest, right: &PowerRequest) -> bool {
    left.controller == right.controller && left.hub == right.hub
}

fn state(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

#[cfg(test)]
mod tests {
    use super::{PowerRequest, execute_all};
    use crate::devices::backend::{Controller, Inventory, Port};

    fn request(serial: &str, hub: &str, port: u8, on: bool) -> PowerRequest {
        PowerRequest {
            controller: Controller::Ykush3 {
                serial: serial.to_owned(),
            },
            hub: hub.to_owned(),
            port,
            on,
            historical: false,
        }
    }

    fn port(serial: &str, hub: &str, number: u8, state: Option<bool>) -> Port {
        Port {
            controller: Controller::Ykush3 {
                serial: serial.to_owned(),
            },
            hub: hub.to_owned(),
            number,
            reported_power: state,
            description: String::new(),
        }
    }

    fn inventory(ports: Vec<Port>) -> Inventory {
        Inventory {
            devices: Vec::new(),
            ports,
            power_status: String::new(),
        }
    }

    #[test]
    fn stale_unknown_and_ambiguous_targets_block_every_write() {
        for (ports, expected) in [
            (
                vec![port("other", "1-1", 1, Some(false))],
                "missing or stale",
            ),
            (vec![port("a", "1-1", 1, None)], "unknown state"),
            (
                vec![
                    port("a", "1-1", 1, Some(false)),
                    port("a", "1-1", 1, Some(false)),
                ],
                "ambiguous",
            ),
        ] {
            let requests = [
                request("first", "1-2", 1, true),
                request("a", "1-1", 1, true),
            ];
            let mut ports = ports;
            ports.push(port("first", "1-2", 1, Some(false)));
            let found = inventory(ports);
            let writes = std::cell::Cell::new(0);
            let result = execute_all(
                &requests,
                || Ok(found),
                |_| {
                    writes.set(writes.get() + 1);
                    Ok(())
                },
            );
            assert!(result.contains(expected), "{result}");
            assert_eq!(writes.get(), 0);
        }
    }

    fn full_board(serial: &str, hub: &str, on: bool) -> Vec<PowerRequest> {
        (1..=3)
            .map(|number| request(serial, hub, number, on))
            .collect()
    }

    #[test]
    fn native_all_uses_one_command_per_serial_not_one_per_port() {
        let mut requests = full_board("serial-a", "1-1", false);
        requests.extend(full_board("serial-b", "1-2", false));
        let found = inventory(
            requests
                .iter()
                .map(|r| {
                    let Controller::Ykush3 { serial } = &r.controller else {
                        unreachable!()
                    };
                    port(serial, &r.hub, r.port, Some(true))
                })
                .collect(),
        );
        let mut attempted = Vec::new();
        let result = execute_all(
            &requests,
            || Ok(found),
            |request| {
                attempted.push((request.controller.clone(), request.hub.clone(), request.on));
                Ok(())
            },
        );
        assert_eq!(
            attempted,
            [
                (
                    Controller::Ykush3 {
                        serial: "serial-a".into()
                    },
                    "1-1".into(),
                    false
                ),
                (
                    Controller::Ykush3 {
                        serial: "serial-b".into()
                    },
                    "1-2".into(),
                    false
                ),
            ]
        );
        assert!(result.contains("6 ports"), "{result}");
    }

    #[test]
    fn failed_target_stops_batch_and_reports_partial_uncertainty() {
        let mut requests = full_board("a", "1-1", true);
        requests.extend(full_board("b", "1-2", true));
        requests.extend(full_board("c", "1-3", true));
        let found = inventory(
            requests
                .iter()
                .map(|r| {
                    let Controller::Ykush3 { serial } = &r.controller else {
                        unreachable!()
                    };
                    port(serial, &r.hub, r.port, Some(false))
                })
                .collect(),
        );
        let mut attempted = Vec::new();
        let result = execute_all(
            &requests,
            || Ok(found),
            |request| {
                attempted.push(request.controller.clone());
                if attempted.len() == 2 {
                    eros::bail!("readback failed");
                }
                Ok(())
            },
        );
        assert_eq!(
            attempted,
            vec![
                Controller::Ykush3 {
                    serial: "a".to_owned()
                },
                Controller::Ykush3 {
                    serial: "b".to_owned()
                },
            ]
        );
        assert!(result.contains("after 3 verified ports"), "{result}");
        assert!(result.contains("serial b"), "{result}");
        assert!(result.contains("may have changed state"), "{result}");
        assert!(
            result.contains("Remaining boards were not attempted"),
            "{result}"
        );
    }

    #[test]
    fn empty_and_mixed_batches_do_not_scan_or_write() {
        for requests in [
            vec![],
            vec![request("a", "1-1", 1, true), request("b", "1-2", 1, false)],
        ] {
            let result = execute_all(
                &requests,
                || panic!("invalid batch must not scan"),
                |_| panic!("invalid batch must not write"),
            );
            assert!(result.starts_with("Power operation refused"), "{result}");
        }
    }

    #[test]
    fn native_all_rejects_partial_and_duplicate_port_sets_before_any_command() {
        for numbers in [vec![1], vec![1, 2], vec![1, 2, 3, 3]] {
            let requests: Vec<_> = numbers
                .into_iter()
                .map(|number| request("a", "1-1", number, true))
                .collect();
            let found = inventory(
                (1..=3)
                    .map(|number| port("a", "1-1", number, Some(false)))
                    .collect(),
            );
            let result = execute_all(
                &requests,
                || Ok(found),
                |_| panic!("invalid target set must not execute"),
            );
            assert!(result.starts_with("Power operation refused"), "{result}");
        }
    }
}
