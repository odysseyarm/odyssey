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
mod tests;
