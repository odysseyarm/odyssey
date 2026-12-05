#[path = "yepkit.rs"]
mod yepkit;

use std::collections::HashSet;
use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use eros::Context as _;
use nusb::MaybeFuture as _;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Eq, PartialEq)]
pub(super) struct Device {
    pub name: String,
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<String>,
    pub location: String,
    #[serde(skip)]
    pub present: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Controller {
    Uhubctl,
    Ykush3 { serial: String },
}

/// What kind of identity `controller_identity` returns.
pub(super) fn controller_label(controller: &Controller) -> &'static str {
    match controller {
        Controller::Uhubctl => "uhubctl hub",
        Controller::Ykush3 { .. } => "YKUSH3 serial",
    }
}

pub(super) fn controller_identity<'a>(controller: &'a Controller, hub: &'a str) -> &'a str {
    match controller {
        Controller::Uhubctl => hub,
        Controller::Ykush3 { serial } => serial,
    }
}

#[derive(Debug, Clone)]
pub(super) struct Port {
    pub hub: String,
    pub controller: Controller,
    pub number: u8,
    pub reported_power: Option<bool>,
    pub description: String,
}

impl Port {
    pub(super) fn hub_id(&self) -> String {
        match &self.controller {
            Controller::Uhubctl => format!("uhubctl:{}", self.hub),
            Controller::Ykush3 { serial } => format!("ykush3:{serial}"),
        }
    }

    pub(super) fn key(&self) -> String {
        format!("{}:{}", self.hub_id(), self.number)
    }
}

#[derive(Debug, Clone)]
pub(super) struct Inventory {
    pub devices: Vec<Device>,
    pub ports: Vec<Port>,
    pub power_status: String,
}

pub(super) fn device_port<'a>(device: &Device, inventory: &'a Inventory) -> Option<&'a Port> {
    let (parent, number) = device_location_parent(&device.location)?;
    let parent = normalize_location(&parent)?;
    let mut matches = inventory.ports.iter().filter(|port| {
        port.reported_power.is_some()
            && usb_port_number(&port.controller, port.number) == Some(number)
            && normalize_location(&port.hub).as_deref() == Some(parent.as_str())
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

fn usb_port_number(controller: &Controller, physical: u8) -> Option<u8> {
    match controller {
        // YKUSH3's physical socket 1 corresponds to USB hub port 3.
        Controller::Ykush3 { .. } => (1..=3).contains(&physical).then(|| 4 - physical),
        Controller::Uhubctl => (physical != 0).then_some(physical),
    }
}

#[test]
fn ykush_devices_use_physical_socket_numbers() {
    let controller = Controller::Ykush3 {
        serial: "board".into(),
    };
    let inventory = Inventory {
        devices: vec![],
        ports: (1..=3)
            .map(|number| Port {
                hub: "3-4".into(),
                controller: controller.clone(),
                number,
                reported_power: Some(true),
                description: String::new(),
            })
            .collect(),
        power_status: String::new(),
    };
    for (physical, location) in [(1, "003-4.3"), (2, "003-4.2"), (3, "003-4.1")] {
        let device = Device {
            name: String::new(),
            vid: 0x1915,
            pid: 0x5211,
            serial: None,
            location: location.into(),
            present: true,
        };
        assert_eq!(
            device_port(&device, &inventory).map(|port| port.number),
            Some(physical)
        );
        let selected = usb_port_number(&controller, physical);
        assert!(downstream_of(location, "3-4", selected));
        let other = if physical == 1 { 2 } else { 1 };
        assert!(!downstream_of(
            location,
            "3-4",
            usb_port_number(&controller, other)
        ));
    }
}

pub(super) fn normalize_location(location: &str) -> Option<String> {
    fn component(value: &str) -> Option<String> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = value.parse::<u8>().ok()?;
        (number > 0).then(|| number.to_string())
    }

    let (bus, chain) = location
        .split_once('-')
        .map_or((location, None), |(bus, chain)| (bus, Some(chain)));
    let mut result = component(bus)?;
    if let Some(chain) = chain {
        if chain.is_empty() {
            return None;
        }
        let parts = chain
            .split('.')
            .map(component)
            .collect::<Option<Vec<_>>>()?;
        result.push('-');
        result.push_str(&parts.join("."));
    }
    Some(result)
}

fn device_location_parent(location: &str) -> Option<(String, u8)> {
    let normalized = normalize_location(location)?;
    let (bus, chain) = normalized.split_once('-')?;
    let mut parts = chain.split('.').collect::<Vec<_>>();
    let number = parts.pop()?.parse::<u8>().ok()?;
    if number == 0 {
        return None;
    }
    let parent = if parts.is_empty() {
        bus.to_owned()
    } else {
        format!("{bus}-{}", parts.join("."))
    };
    Some((parent, number))
}

fn format_location(info: &nusb::DeviceInfo) -> String {
    let chain = info
        .port_chain()
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(".");
    if chain.is_empty() {
        info.bus_id().to_owned()
    } else {
        format!("{}-{chain}", info.bus_id())
    }
}

const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) fn scan() -> eros::Result<Inventory> {
    let listed = nusb::list_devices()
        .wait()
        .context("Failed to list USB devices")?
        .collect::<Vec<_>>();
    let ykush_hubs = yepkit::controller_hubs(&listed);
    let (ykush_boards, ykush_errors) = yepkit::discover(&listed);
    let mut devices = listed
        .iter()
        .map(|info| Device {
            name: display_safe(info.product_string().unwrap_or("Unknown USB device")),
            vid: info.vendor_id(),
            pid: info.product_id(),
            serial: info.serial_number().map(display_safe),
            location: display_safe(&format_location(info)),
            present: true,
        })
        .collect::<Vec<_>>();
    devices.sort_by(|left, right| {
        left.location
            .cmp(&right.location)
            .then_with(|| left.vid.cmp(&right.vid))
            .then_with(|| left.pid.cmp(&right.pid))
            .then_with(|| left.serial.cmp(&right.serial))
    });
    let mut ports;
    let mut statuses = Vec::new();
    match run_uhubctl(&[]) {
        Ok(output) if output.status.success() => {
            ports = parse_inventory(&String::from_utf8_lossy(&output.stdout));
            statuses.push(if ports.iter().any(|port| port.reported_power.is_some()) {
                "uhubctl reports independently switchable ports".to_owned()
            } else {
                "uhubctl reports no independently switchable ports".to_owned()
            });
        }
        Ok(output) => {
            let detail = display_safe(&format!(
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
            statuses.push(if detail.to_lowercase().contains("permission") {
                format!("uhubctl permission failure: {}", detail.trim())
            } else {
                format!("uhubctl inventory failed: {}", detail.trim())
            });
            ports = Vec::new();
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            statuses.push("uhubctl not installed".into());
            ports = Vec::new();
        }
        Err(error) => {
            statuses.push(display_safe(&format!("uhubctl unavailable: {error}")));
            ports = Vec::new();
        }
    }
    suppress_controller_hubs(&mut ports, &ykush_hubs);
    for board in ykush_boards {
        ports.extend(board.ports);
    }
    statuses.extend(ykush_errors);
    Ok(Inventory {
        devices,
        ports,
        power_status: statuses.join("; "),
    })
}

pub(super) fn prepare_power_off(
    controller: &Controller,
    hub: &str,
    port: Option<u8>,
) -> eros::Result<()> {
    let port = port
        .map(|physical| usb_port_number(controller, physical).context("Invalid physical USB port"))
        .transpose()?;
    let targets = nusb::list_devices()
        .wait()?
        .filter(|info| {
            info.vendor_id() == 0x1915
                && matches!(info.product_id(), 0x520f..=0x5211)
                && downstream_of(&format_location(info), hub, port)
        })
        .collect::<Vec<_>>();
    if targets.is_empty() {
        return Ok(());
    }
    eros::ensure!(
        targets.iter().all(|info| info.product_id() != 0x520f),
        "ATS VM does not support ship mode; USB power was not cut"
    );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            use futures::StreamExt as _;
            use odyssey_usb::device::VmDevice;

            for info in targets {
                let id = info.id();
                let mut changes = nusb::watch_devices()?;
                let device = VmDevice::connect_usb_any_mode(info).await?.into_device()?;
                device
                    .power_off()
                    .await
                    .context("ATS refused ship mode; USB power was not cut")?;
                drop(device);
                let disappearance: eros::Result<()> = tokio::time::timeout(TIMEOUT, async {
                    loop {
                        if !nusb::list_devices()
                            .await?
                            .any(|current| current.id() == id)
                        {
                            return Ok(());
                        }
                        eros::ensure!(changes.next().await.is_some(), "USB device watcher ended");
                    }
                })
                .await
                .context("ATS did not reset into ship mode; USB power was not cut")?;
                disappearance?;
            }
            Ok(())
        })
}

fn downstream_of(location: &str, hub: &str, port: Option<u8>) -> bool {
    let (Some(location), Some(hub)) = (normalize_location(location), normalize_location(hub))
    else {
        return false;
    };
    let target = match port {
        Some(port) if port != 0 => {
            format!("{hub}{}{port}", if hub.contains('-') { "." } else { "-" })
        }
        Some(_) => return false,
        None => {
            return location.starts_with(&format!(
                "{hub}{}",
                if hub.contains('-') { "." } else { "-" }
            ));
        }
    };
    location == target || location.starts_with(&format!("{target}."))
}

#[test]
fn ship_mode_targets_only_devices_losing_power() {
    for (location, hub, port, expected) in [
        ("3-4.3", "3-4", Some(3), true),
        ("003-04.03", "3-4", Some(3), true),
        ("3-4.3", "003-04", Some(3), true),
        ("3-4.3.1", "3-4", Some(3), true),
        ("3-4.2", "3-4", Some(3), false),
        ("3-4.30", "3-4", Some(3), false),
        ("3-4", "3-4", None, false),
        ("3-4.3", "3-4", None, true),
        ("3-40.3", "3-4", None, false),
        ("3-4.3", "3", Some(4), true),
        ("3-4.3", "3", None, true),
        ("30-4.3", "3", None, false),
        ("3-4.3", "invalid", None, false),
        ("3-4.3", "3-4", Some(0), false),
    ] {
        assert_eq!(
            downstream_of(location, hub, port),
            expected,
            "{location} {hub} {port:?}"
        );
    }
}

pub(super) fn set_all_power(controller: &Controller, hub: &str, on: bool) -> eros::Result<()> {
    let Controller::Ykush3 { serial } = controller else {
        eros::bail!("Native all-port switching requires a YKUSH3 controller");
    };
    yepkit::set_all_power(serial, hub, on)
}

pub(super) fn set_power(
    controller: &Controller,
    hub: &str,
    port: u8,
    on: bool,
) -> eros::Result<()> {
    match controller {
        Controller::Ykush3 { serial } => return yepkit::set_power(serial, hub, port, on),
        Controller::Uhubctl => {}
    }
    if !valid_location(hub) || port == 0 {
        eros::bail!("Invalid USB hub location or port number");
    }
    let current = run_uhubctl(&[]).context("Revalidating USB hub topology")?;
    if !current.status.success() {
        eros::bail!(
            "Cannot safely validate USB hub topology: {}",
            display_safe(&format!(
                "{} {}",
                String::from_utf8_lossy(&current.stdout),
                String::from_utf8_lossy(&current.stderr)
            ))
        );
    }
    let listed = nusb::list_devices()
        .wait()
        .context("Revalidating controller identities")?
        .collect::<Vec<_>>();
    let mut ports = parse_inventory(&String::from_utf8_lossy(&current.stdout));
    suppress_controller_hubs(&mut ports, &yepkit::controller_hubs(&listed));
    if !ports
        .iter()
        .any(|item| item.hub == hub && item.number == port && item.reported_power.is_some())
    {
        eros::bail!("Hub/port is no longer independently controllable through uhubctl");
    }
    let port_arg = port.to_string();
    let output = run_uhubctl(&[
        "--location",
        hub,
        "--ports",
        &port_arg,
        "--action",
        if on { "on" } else { "off" },
    ])
    .context("Running uhubctl")?;
    if !output.status.success() {
        eros::bail!(
            "uhubctl failed (port state may have changed): {}",
            display_safe(&format!(
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ))
        );
    }
    let after = run_uhubctl(&[]).context("Checking requested USB port state")?;
    if !after.status.success() {
        eros::bail!(
            "uhubctl changed port state but final state could not be verified: {}",
            display_safe(&format!(
                "{} {}",
                String::from_utf8_lossy(&after.stdout),
                String::from_utf8_lossy(&after.stderr)
            ))
        );
    }
    if !parse_inventory(&String::from_utf8_lossy(&after.stdout))
        .iter()
        .any(|item| item.hub == hub && item.number == port && item.reported_power == Some(on))
    {
        eros::bail!("uhubctl exited successfully but requested switch state was not reported");
    }
    Ok(())
}

fn valid_location(location: &str) -> bool {
    normalize_location(location).as_deref() == Some(location)
}

fn display_safe(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(128)
        .collect()
}

/// Hides every hub whose port path after the bus matches a controller's parent,
/// so the YKUSH3's USB3 companion hub (`4-4` for `3-4`) is hidden too.
fn suppress_controller_hubs(ports: &mut Vec<Port>, controller_hubs: &[String]) {
    fn path(hub: &str) -> Option<String> {
        let normalized = normalize_location(hub)?;
        Some(match normalized.split_once('-') {
            Some((_, chain)) => format!("-{chain}"),
            None => normalized,
        })
    }
    let hidden: Vec<_> = controller_hubs.iter().filter_map(|hub| path(hub)).collect();
    ports.retain(|port| path(&port.hub).is_none_or(|path| !hidden.contains(&path)));
}

fn run_uhubctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    const CAP: usize = 1024 * 1024;
    let mut child = Command::new("uhubctl")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let out_reader = thread::spawn(move || read_capped(stdout, CAP));
    let err_reader = thread::spawn(move || read_capped(stderr, CAP));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "uhubctl timed out",
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(error);
            }
        }
    };
    let stdout = out_reader.join().map_err(|panic| {
        std::io::Error::other(format!("uhubctl stdout reader panicked: {panic:?}"))
    })??;
    let stderr = err_reader.join().map_err(|panic| {
        std::io::Error::other(format!("uhubctl stderr reader panicked: {panic:?}"))
    })??;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn read_capped(mut reader: impl Read, cap: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        let keep = count.min(cap.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&buffer[..keep]);
    }
    Ok(bytes)
}

#[test]
fn resolves_only_exact_current_controllable_parent_port() {
    let inventory = Inventory {
        devices: vec![],
        ports: vec![
            Port {
                hub: "5-1.3".into(),
                controller: Controller::Uhubctl,
                number: 2,
                reported_power: Some(false),
                description: String::new(),
            },
            Port {
                hub: "5".into(),
                controller: Controller::Uhubctl,
                number: 3,
                reported_power: Some(true),
                description: String::new(),
            },
        ],
        power_status: String::new(),
    };
    let device = |location: &str| Device {
        name: String::new(),
        vid: 0,
        pid: 0,
        serial: None,
        location: location.into(),
        present: false,
    };
    assert_eq!(
        device_port(&device("005-1.3.2"), &inventory).map(|port| port.number),
        Some(2)
    );
    assert!(
        device_port(
            &device("005-1.3.2"),
            &Inventory {
                ports: vec![inventory.ports[1].clone()],
                ..inventory.clone()
            }
        )
        .is_none()
    );
    assert_eq!(
        device_port(&device("005-3"), &inventory).map(|port| port.number),
        Some(3)
    );
    assert!(device_port(&device("005"), &inventory).is_none());
    assert!(device_port(&device("005-1.3.x"), &inventory).is_none());
    let unknown = Inventory {
        ports: vec![Port {
            reported_power: None,
            ..inventory.ports[0].clone()
        }],
        ..inventory.clone()
    };
    assert!(device_port(&device("5-1.3.2"), &unknown).is_none());
    let duplicate = Inventory {
        ports: vec![inventory.ports[0].clone(), inventory.ports[0].clone()],
        ..inventory
    };
    assert!(device_port(&device("5-1.3.2"), &duplicate).is_none());
}

#[test]
fn serial_addressed_ports_keep_same_number_controllers_distinct() {
    let port = |serial: &str| Port {
        hub: "3-4".into(),
        controller: Controller::Ykush3 {
            serial: serial.into(),
        },
        number: 1,
        reported_power: Some(true),
        description: String::new(),
    };
    let left = port("Y3A");
    let right = port("Y3B");
    assert_ne!(left.key(), right.key());
    assert_eq!(left.hub_id(), "ykush3:Y3A");
    assert_eq!(right.hub_id(), "ykush3:Y3B");
}

#[test]
fn device_port_does_not_guess_between_same_number_serial_hubs() {
    let port = |serial: &str| Port {
        hub: "3-4".into(),
        controller: Controller::Ykush3 {
            serial: serial.into(),
        },
        number: 1,
        reported_power: Some(true),
        description: String::new(),
    };
    let inventory = Inventory {
        devices: Vec::new(),
        ports: vec![port("Y3A"), port("Y3B")],
        power_status: String::new(),
    };
    let device = Device {
        name: String::new(),
        vid: 0,
        pid: 0,
        serial: None,
        location: "3-4.1".into(),
        present: true,
    };
    assert!(device_port(&device, &inventory).is_none());
}

#[test]
fn suppresses_generic_ports_on_ykush_controller_hub_and_usb3_companion() {
    let port = |hub: &str| Port {
        hub: hub.into(),
        controller: Controller::Uhubctl,
        number: 4,
        reported_power: Some(true),
        description: String::new(),
    };
    let mut ports = vec![
        port("3-4"),
        port("4-4"),
        port("3-4.4"),
        port("3-5"),
        port("4-5"),
    ];
    suppress_controller_hubs(&mut ports, &["3-4".into()]);
    assert_eq!(
        ports
            .iter()
            .map(|port| port.hub.as_str())
            .collect::<Vec<_>>(),
        ["3-4.4", "3-5", "4-5"]
    );
}

fn parse_inventory(text: &str) -> Vec<Port> {
    let mut result = Vec::new();
    let mut duplicated = HashSet::new();
    let mut hub: Option<String> = None;
    let mut individual = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Current status for hub ") {
            let location = rest.split_whitespace().next().unwrap_or("");
            hub = valid_location(location).then(|| location.to_owned());
            individual = rest.trim_end().ends_with(", ppps]");
            continue;
        }
        let Some(location) = hub.as_ref().filter(|_| individual) else {
            continue;
        };
        let Some(rest) = trimmed.strip_prefix("Port ") else {
            continue;
        };
        let Some((num, state)) = rest.split_once(':') else {
            continue;
        };
        let Ok(number) = num.trim().parse::<u8>() else {
            continue;
        };
        if number == 0 {
            continue;
        }
        let flags = state.split('[').next().unwrap_or("").to_ascii_lowercase();
        let on = flags.split_whitespace().any(|word| word == "power");
        let off = flags.split_whitespace().any(|word| word == "off");
        let reported_power = match (on, off) {
            (true, false) => Some(true),
            (false, true) => Some(false),
            _ => None,
        };
        if result
            .iter()
            .any(|item: &Port| item.hub == *location && item.number == number)
        {
            duplicated.insert((location.clone(), number));
            result.retain(|item| item.hub != *location || item.number != number);
        } else if !duplicated.contains(&(location.clone(), number)) {
            result.push(Port {
                hub: location.clone(),
                controller: Controller::Uhubctl,
                number,
                reported_power,
                description: display_safe(state.trim()),
            });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_root_hubs_unknown_states_duplicates_and_rejects_ganged_or_malformed() {
        let output = "Current status for hub 2 [1234:5678 Hub, ppps]\n Port 1: 0100 power\n Port 2: 0000 off\n Port 3: xxxx unknown\n Port 3: 0100 power\nCurrent status for hub 2-1 [1234:5678 Hub, ppps]\n Port 1: 0000 off\nCurrent status for hub 2-2 [1234:5678 Ganged, ganged]\n Port 1: 0100 power\nCurrent status for hub 2-3 [1234:5678 no mode]\n Port 1: 0100 power\nHub 9-1 [misleading ppps]\n Port 1: 0100 power";
        let ports = parse_inventory(output);
        assert_eq!(ports.len(), 3);
        assert_eq!(
            (
                ports[0].hub.as_str(),
                ports[0].number,
                ports[0].reported_power
            ),
            ("2", 1, Some(true))
        );
        assert_eq!(
            (
                ports[1].hub.as_str(),
                ports[1].number,
                ports[1].reported_power
            ),
            ("2", 2, Some(false))
        );
        assert_eq!(
            (
                ports[2].hub.as_str(),
                ports[2].number,
                ports[2].reported_power
            ),
            ("2-1", 1, Some(false))
        );
        assert!(valid_location("1"));
        assert!(valid_location("1-2.3"));
        assert!(!valid_location("-1"));
        assert!(!valid_location("1-0"));
        assert!(!valid_location("1-2,3"));
        assert!(!valid_location("1-02"));
        assert_eq!(display_safe("hello\u{1b}[31m\nworld"), "hello[31mworld");
    }
}
