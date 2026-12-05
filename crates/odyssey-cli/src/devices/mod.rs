mod backend;
mod cache;
mod hubs;
mod illustrations;
mod power;

use std::io::{self, IsTerminal as _};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use backend::{Controller, Inventory, Port, controller_identity, controller_label};
use eros::Context as _;
use power::{PowerAction, PowerRequest};
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

#[derive(Debug)]
enum Work {
    Scan,
    Power(PowerAction),
}

enum Update {
    Inventory(Inventory),
    Failed(String),
    PowerFinished(String),
}

struct Screen {
    inventory: Option<Inventory>,
    port_filter: Option<String>,
    missing_port: Option<String>,
    selection: ListState,
    pending: Option<PowerAction>,
    confirmation_selection: ListState,
    status: String,
    fresh: bool,
}

impl Screen {
    fn new() -> Self {
        Self {
            inventory: None,
            port_filter: None,
            missing_port: None,
            selection: ListState::default().with_selected(Some(0)),
            pending: None,
            confirmation_selection: ListState::default().with_selected(Some(0)),
            status: "Scanning USB devices...".into(),
            fresh: false,
        }
    }

    fn visible_ports(&self) -> impl Iterator<Item = &Port> + '_ {
        self.inventory
            .as_ref()
            .into_iter()
            .flat_map(|inventory| inventory.ports.iter())
            .filter(|port| {
                self.port_filter
                    .as_ref()
                    .is_some_and(|hub| hub.split_once(':') == Some(hub_identity(port)))
            })
    }

    fn count(&self) -> usize {
        self.visible_ports().count()
    }

    fn selected_key(&self) -> Option<String> {
        self.selected_port().map(Port::key)
    }

    fn update(&mut self, mut inventory: Inventory) {
        let selected = self.selected_key().or_else(|| self.missing_port.clone());
        inventory.ports.sort_by(|left, right| {
            hub_identity(left)
                .cmp(&hub_identity(right))
                .then_with(|| left.number.cmp(&right.number))
        });
        inventory
            .devices
            .retain(|device| illustrations::supported(device.vid, device.pid));
        if self.port_filter.is_none() {
            self.port_filter = inventory.ports.first().map(Port::hub_id);
        }
        if self.inventory.is_none() {
            self.status = "Select a physical port; [/], Left/Right or Tab select a hub.".into();
        }
        self.inventory = Some(inventory);
        let selected_index = self
            .visible_ports()
            .position(|port| Some(port.key()) == selected);
        let missing = selected.is_some() && selected_index.is_none();
        self.selection.select(if missing {
            None
        } else {
            (self.count() > 0).then_some(selected_index.unwrap_or(0))
        });
        self.missing_port = if missing { selected } else { None };
        self.pending = None;
        self.fresh = true;
    }

    fn cycle_filter(&mut self, forward: bool) {
        self.missing_port = None;
        let mut hubs: Vec<_> = self
            .inventory
            .as_ref()
            .into_iter()
            .flat_map(|inventory| inventory.ports.iter().map(Port::hub_id))
            .collect();
        hubs.sort();
        hubs.dedup();
        let current = self
            .port_filter
            .as_ref()
            .and_then(|filter| hubs.iter().position(|hub| hub == filter));
        self.port_filter = if hubs.is_empty() {
            None
        } else {
            let index = current.map_or(if forward { 0 } else { hubs.len() - 1 }, |index| {
                if forward {
                    (index + 1) % hubs.len()
                } else {
                    (index + hubs.len() - 1) % hubs.len()
                }
            });
            Some(hubs[index].clone())
        };
        self.selection.select((self.count() > 0).then_some(0));
    }

    fn move_selection(&mut self, down: bool) {
        self.missing_port = None;
        let count = self.count();
        self.selection.select(if count == 0 {
            None
        } else {
            let index = self.selection.selected().unwrap_or(0).min(count - 1);
            Some(if down {
                (index + 1) % count
            } else {
                (index + count - 1) % count
            })
        });
    }

    fn request_power(&mut self, on: bool) {
        if !self.fresh {
            self.status =
                "Inventory unavailable or stale; refresh before controlling power.".into();
            return;
        }
        let Some(port) = self.selected_port() else {
            self.status = "No currently controllable hub port at this USB location.".into();
            return;
        };
        if port.reported_power.is_none() {
            self.status = "Port power state is unknown; control unavailable.".into();
            return;
        }
        let historical = self.selected_device().is_some_and(|device| !device.present);
        self.pending = Some(PowerAction::Single(PowerRequest {
            controller: port.controller.clone(),
            hub: port.hub.clone(),
            port: port.number,
            on,
            historical,
        }));
    }

    fn selected_port(&self) -> Option<&Port> {
        self.visible_ports().nth(self.selection.selected()?)
    }

    fn selected_device(&self) -> Option<&backend::Device> {
        let inventory = self.inventory.as_ref()?;
        let port = self.selected_port()?;
        inventory.devices.iter().find(|device| {
            backend::device_port(device, inventory).is_some_and(|mapped| {
                mapped.controller == port.controller
                    && mapped.hub == port.hub
                    && mapped.number == port.number
            })
        })
    }

    fn request_all_power(&mut self, on: bool) {
        self.request_hubs_power(on, false);
    }

    fn request_hubs_power(&mut self, on: bool, all_hubs: bool) {
        if !self.fresh {
            self.status = "Refresh before changing YKUSH3 power.".into();
            return;
        }
        let ports = || {
            self.inventory
                .as_ref()
                .into_iter()
                .flat_map(|inventory| &inventory.ports)
                .filter(|port| matches!(&port.controller, Controller::Ykush3 { .. }))
                .filter(|port| {
                    all_hubs
                        || self
                            .port_filter
                            .as_ref()
                            .is_some_and(|hub| hub.split_once(':') == Some(hub_identity(port)))
                })
        };
        if ports().any(|port| port.reported_power.is_none()) {
            self.status =
                "A displayed port has unknown power state; all-ports control unavailable.".into();
            return;
        }
        let requests: Vec<_> = ports()
            .map(|port| PowerRequest {
                controller: port.controller.clone(),
                hub: port.hub.clone(),
                port: port.number,
                on,
                historical: false,
            })
            .collect();
        if requests.is_empty() {
            self.status = "No YKUSH3 ports in the requested scope.".into();
            return;
        }
        self.confirmation_selection.select(Some(0));
        self.pending = Some(PowerAction::All(requests));
    }
}

struct RestoreTerminal;

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

pub(super) fn run() -> eros::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eros::bail!("devices requires an interactive terminal");
    }
    let mut remembered = cache::Cache::load().context("Load remembered USB positions")?;
    let (requests, work) = mpsc::sync_channel(1);
    let (results, updates) = mpsc::sync_channel(1);
    let worker = thread::spawn(move || scan_worker(&work, &results, &mut remembered));
    let result = run_terminal(&requests, &updates);
    drop(requests);
    drop(updates);
    if worker.join().is_err() {
        eros::bail!("USB discovery worker panicked");
    }
    result
}

pub(super) fn set_ykush_power(serial: &str, port: u8, on: bool) -> eros::Result<()> {
    let inventory = backend::scan().context("Scan USB devices")?;
    let target = Controller::Ykush3 {
        serial: serial.to_owned(),
    };
    let Some(found) = inventory
        .ports
        .iter()
        .find(|item| item.controller == target && item.number == port)
    else {
        eros::bail!("YKUSH3 {serial} port {port} not found");
    };
    backend::set_power(&found.controller, &found.hub, port, on)
}

fn scan_worker(work: &Receiver<Work>, results: &SyncSender<Update>, remembered: &mut cache::Cache) {
    while let Ok(request) = work.recv() {
        let update = match request {
            Work::Scan => match backend::scan() {
                Ok(mut inventory) => {
                    if let Err(error) = remembered.refresh(&mut inventory) {
                        let warning = format!("USB positions could not be saved: {error:#?}");
                        inventory.power_status = if inventory.power_status.is_empty() {
                            warning
                        } else {
                            format!("{}; {warning}", inventory.power_status)
                        };
                    }
                    Update::Inventory(inventory)
                }
                Err(error) => Update::Failed(format!("USB scan failed: {error:#?}")),
            },
            Work::Power(action) => Update::PowerFinished(power::execute(action)),
        };
        if results.send(update).is_err() {
            break;
        }
    }
}

fn run_terminal(requests: &SyncSender<Work>, updates: &Receiver<Update>) -> eros::Result<()> {
    enable_raw_mode().context("Enable terminal input")?;
    let _restore = RestoreTerminal;
    execute!(io::stdout(), EnterAlternateScreen).context("Open device console")?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).context("Initialize terminal")?;
    let mut screen = Screen::new();
    requests.send(Work::Scan).context("Start USB scan")?;
    let mut busy = true;
    let mut next_scan = Instant::now();
    loop {
        while let Ok(update) = updates.try_recv() {
            busy = false;
            next_scan = Instant::now() + Duration::from_secs(2);
            match update {
                Update::Inventory(inventory) => screen.update(inventory),
                Update::Failed(message) => {
                    screen.fresh = false;
                    screen.pending = None;
                    screen.status = message;
                }
                Update::PowerFinished(message) => {
                    screen.status = message;
                    screen.fresh = false;
                    next_scan = Instant::now();
                }
            }
        }
        if !busy && screen.pending.is_none() && Instant::now() >= next_scan {
            requests.send(Work::Scan).context("Refresh USB inventory")?;
            busy = true;
        }
        terminal
            .draw(|frame| draw(frame, &mut screen, busy))
            .context("Draw device console")?;
        if !event::poll(Duration::from_millis(100)).context("Poll terminal input")? {
            continue;
        }
        let Event::Key(key) = event::read().context("Read terminal input")? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            break;
        }
        if let Some(PowerAction::All(requests)) = &screen.pending
            && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            let count = requests.len();
            if count > 0 {
                let index = screen
                    .confirmation_selection
                    .selected()
                    .unwrap_or(0)
                    .min(count - 1);
                screen
                    .confirmation_selection
                    .select(Some(if key.code == KeyCode::Down {
                        (index + 1) % count
                    } else {
                        (index + count - 1) % count
                    }));
            }
            continue;
        }
        if let Some(request) = screen.pending.take() {
            if key.code == KeyCode::Char('y') && !busy {
                requests
                    .send(Work::Power(request))
                    .context("Request selected port power")?;
                busy = true;
                screen.fresh = false;
                screen.status = "Changing confirmed port power...".into();
            } else {
                screen.status = "Power change cancelled.".into();
            }
            continue;
        }
        match key.code {
            KeyCode::Char('[') | KeyCode::Left => screen.cycle_filter(false),
            KeyCode::Char(']') | KeyCode::Right | KeyCode::Tab => screen.cycle_filter(true),
            KeyCode::Down | KeyCode::Char('j') => screen.move_selection(true),
            KeyCode::Up | KeyCode::Char('k') => screen.move_selection(false),
            KeyCode::Char('r') => next_scan = Instant::now(),
            KeyCode::Char('o') if !busy => screen.request_power(true),
            KeyCode::Char('f') if !busy => screen.request_power(false),
            KeyCode::Char('O') if !busy => screen.request_all_power(true),
            KeyCode::Char('F') if !busy => screen.request_all_power(false),
            KeyCode::Char('A') if !busy => screen.request_hubs_power(true, true),
            KeyCode::Char('X') if !busy => screen.request_hubs_power(false, true),
            _ => {}
        }
    }
    Ok(())
}

fn draw(frame: &mut Frame<'_>, screen: &mut Screen, busy: bool) {
    let area = frame.area();
    if area.width < 65 || area.height < 19 {
        frame.render_widget(
            Paragraph::new("Resize terminal to at least 65 x 19. q: quit"),
            area,
        );
        return;
    }
    let [header, body, status, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(10),
        Constraint::Length(4),
        Constraint::Length(2),
    ])
    .areas(area);
    let title = format!(
        "Odyssey USB power   {}",
        if busy { "Scanning / working" } else { "Live" }
    );
    frame.render_widget(Paragraph::new(title).block(Block::bordered()), header);
    let [list, mut details] =
        Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(body);
    let items: Vec<ListItem<'_>> = screen
        .inventory
        .as_ref()
        .map_or_else(Vec::new, |inventory| {
            screen
                .visible_ports()
                .map(|port| {
                    let label = inventory
                        .devices
                        .iter()
                        .find(|device| {
                            backend::device_port(device, inventory).is_some_and(|mapped| {
                                mapped.hub == port.hub
                                    && mapped.number == port.number
                                    && mapped.controller == port.controller
                            })
                        })
                        .map(|device| {
                            let (name, _) =
                                illustrations::describe(device.vid, device.pid, &device.name);
                            if device.present {
                                name.to_owned()
                            } else {
                                format!("Last seen: {name}")
                            }
                        });
                    ListItem::new(format!(
                        "Port {} [{}]\n{}",
                        port.number,
                        power_label(port.reported_power),
                        label.as_deref().unwrap_or(&port.description)
                    ))
                })
                .collect()
        });
    frame.render_stateful_widget(
        List::new(items)
            .block(Block::bordered().title(format!(
                "Ports | {}",
                screen.port_filter.as_deref().unwrap_or("no hub")
            )))
            .highlight_symbol("> ")
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        list,
        &mut screen.selection,
    );
    if let Some(inventory) = &screen.inventory {
        let count = u16::try_from(hubs::count(inventory)).unwrap_or(u16::MAX);
        if count > 0 {
            let extra = 2 + u16::from(!screen.fresh);
            let minimum = count.saturating_mul(4).saturating_add(extra);
            let desired = count.saturating_mul(6).saturating_add(extra);
            let height = desired
                .min(details.height.saturating_sub(3))
                .max(minimum.min(details.height));
            let [boards, remaining] =
                Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(details);
            hubs::draw(
                frame,
                boards,
                inventory,
                screen.selected_port(),
                screen.pending.as_ref(),
                screen.fresh,
            );
            details = remaining;
        }
    }
    if let Some(device) = screen.selected_device() {
        let (name, art) = illustrations::describe(device.vid, device.pid, &device.name);
        let accent = if device.vid == 0x1915 {
            Color::Yellow
        } else {
            Color::LightGreen
        };
        let block = Block::bordered()
            .title("Selected device")
            .border_style(Style::default().fg(accent));
        let inner = block.inner(details);
        frame.render_widget(block, details);
        let [title, picture, metadata] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(6),
        ])
        .areas(inner);
        frame.render_widget(
            Paragraph::new(name).style(Style::default().fg(accent).add_modifier(Modifier::BOLD)),
            title,
        );
        frame.render_widget(
            Paragraph::new(art).style(Style::default().fg(accent)),
            picture,
        );
        frame.render_widget(
            Paragraph::new(format!(
                "Status: {}\nUSB: {}\nVID:PID {:04x}:{:04x}\nSerial: {}\nLocation: {}\nPort: {}",
                if device.present {
                    "connected"
                } else {
                    "last seen here; offline or unplugged"
                },
                device.name,
                device.vid,
                device.pid,
                device.serial.as_deref().unwrap_or("not reported"),
                device.location,
                screen
                    .inventory
                    .as_ref()
                    .and_then(|inventory| backend::device_port(device, inventory))
                    .map_or_else(
                        || "control unavailable".into(),
                        |port| format!(
                            "{} {}: USB hub {} port {} [{}]",
                            controller_label(&port.controller),
                            controller_identity(&port.controller, &port.hub),
                            port.hub,
                            port.number,
                            power_label(port.reported_power)
                        ),
                    ),
            ))
            .wrap(Wrap { trim: false }),
            metadata,
        );
    } else {
        let text = screen
            .visible_ports()
            .nth(screen.selection.selected().unwrap_or(usize::MAX))
            .map_or_else(
                || "No ports on the selected hub.\n\nUse [/], Left/Right or Tab to select another hub. Check hub support and USB permissions.".into(),
                |port| format!(
                    "{} {}\nPhysical USB hub: {}\nPhysical port: {}\n\nHub-reported switch state: {}\n{}\n\nThe port may supply a hub and every device below it. {}\nExternal power and batteries can also keep devices running.\n\no: request switch on   f: request switch off",
                    controller_label(&port.controller),
                    controller_identity(&port.controller, &port.hub),
                    port.hub,
                    port.number,
                    power_label(port.reported_power),
                    port.description,
                    if matches!(&port.controller, Controller::Uhubctl) {
                        "uhubctl report is not voltage; verify VBUS separately."
                    } else {
                        "Verify VBUS separately."
                    }
                )
            );
        frame.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title("Selected port")),
            details,
        );
    }
    let power = screen
        .inventory
        .as_ref()
        .map_or("Detecting hub power support...", |inventory| {
            inventory.power_status.as_str()
        });
    frame.render_widget(
        Paragraph::new(format!("{}\n{}", screen.status, power)).wrap(Wrap { trim: false }),
        status,
    );
    frame.render_widget(Paragraph::new("[/]/Tab or Left/Right: hub  arrows: port  r: refresh  q: quit\no/f: port  O/F: hub  A/X: ALL hubs on/off  y: confirm"), footer);
    if let Some(action) = &screen.pending {
        if let PowerAction::All(requests) = action {
            let popup = Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2);
            frame.render_widget(Clear, popup);
            let block = Block::bordered().title("Confirm native YKUSH3 all-port command");
            let inner = block.inner(popup);
            frame.render_widget(block, popup);
            let [summary, targets, warning] = Layout::vertical([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(5),
            ])
            .areas(inner);
            let on = requests.first().is_some_and(|request| request.on);
            frame.render_widget(
                Paragraph::new(format!(
                    "Set all {} YKUSH3 ports {}?\nTargets: listed YKUSH3 boards",
                    requests.len(),
                    if on { "ON" } else { "OFF" },
                ))
                .wrap(Wrap { trim: false }),
                summary,
            );
            let items: Vec<_> = requests
                .iter()
                .map(|request| {
                    ListItem::new(format!(
                        "{} {}\nUSB hub {} | physical port {}",
                        controller_label(&request.controller),
                        controller_identity(&request.controller, &request.hub),
                        request.hub,
                        request.port,
                    ))
                })
                .collect();
            frame.render_stateful_widget(
                List::new(items)
                    .highlight_symbol("> ")
                    .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
                targets,
                &mut screen.confirmation_selection,
            );
            frame.render_widget(Paragraph::new(
                "Native command per board; multiple boards are not atomic.\nOFF can interrupt writes/flashing.\nUp/Down: targets  y: confirm  q: quit  other: cancel"
            ).wrap(Wrap { trim: false }), warning);
            return;
        }
        let PowerAction::Single(request) = action else {
            return;
        };
        let popup = Rect::new(
            area.x + area.width / 8,
            area.y + area.height / 4,
            area.width * 3 / 4,
            11,
        );
        let identity = format!(
            "{} {}",
            controller_label(&request.controller),
            controller_identity(&request.controller, &request.hub)
        );
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(format!(
                "Request {} switch at {identity}, USB hub {}, physical port {}?\n{}\nAffects downstream devices. Off may interrupt writes or flashing.\n{}\ny: confirm   q: quit   any other key: cancel",
                if request.on { "ON" } else { "OFF" },
                request.hub,
                request.port,
                if request.historical {
                    "Historical label: verify what is plugged into this port."
                } else {
                    ""
                },
                if matches!(&request.controller, Controller::Uhubctl) {
                    "uhubctl report is not VBUS voltage; verify separately."
                } else {
                    ""
                }
            ))
            .wrap(Wrap { trim: true })
            .block(Block::default().borders(Borders::ALL).title("Confirm hub switch")),
            popup,
        );
    }
}
fn hub_identity(port: &Port) -> (&str, &str) {
    match &port.controller {
        Controller::Uhubctl => ("uhubctl", &port.hub),
        Controller::Ykush3 { serial } => ("ykush3", serial),
    }
}

fn power_label(reported_power: Option<bool>) -> &'static str {
    match reported_power {
        Some(true) => "reported on",
        Some(false) => "reported off",
        None => "reported state unknown",
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::backend::{Controller, Device, Inventory, Port};
    use super::{PowerAction, PowerRequest, Screen, draw};

    fn inventory() -> Inventory {
        Inventory {
            devices: vec![Device {
                name: "device".into(),
                vid: 0x1915,
                pid: 0x5211,
                serial: None,
                present: true,
                location: "1-2.3".into(),
            }],
            ports: vec![Port {
                hub: "1-2".into(),
                controller: Controller::Uhubctl,
                number: 3,
                reported_power: Some(false),
                description: "empty".into(),
            }],
            power_status: String::new(),
        }
    }
    fn two_hub_inventory() -> Inventory {
        let mut inventory = inventory();
        inventory.ports[0].controller = Controller::Ykush3 {
            serial: "YK-A".into(),
        };
        inventory.ports.push(Port {
            hub: "1-3".into(),
            controller: Controller::Ykush3 {
                serial: "YK-B".into(),
            },
            number: 3,
            reported_power: Some(true),
            description: "second hub port".into(),
        });
        inventory
    }

    fn rendered(screen: &mut Screen) -> String {
        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, screen, false))
            .expect("draw test terminal");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    #[test]
    fn selected_hub_preserves_physical_command_identity_after_refresh() {
        let mut screen = Screen::new();
        screen.update(two_hub_inventory());
        assert_eq!(screen.port_filter.as_deref(), Some("ykush3:YK-A"));
        assert_eq!(screen.count(), 1);
        screen.cycle_filter(true);
        let mut reordered = two_hub_inventory();
        reordered.ports.reverse();
        screen.update(reordered);
        assert_eq!(screen.selected_key().as_deref(), Some("ykush3:YK-B:3"));
        screen.request_power(false);
        assert_eq!(
            screen.pending,
            Some(PowerAction::Single(PowerRequest {
                controller: Controller::Ykush3 {
                    serial: "YK-B".into()
                },
                hub: "1-3".into(),
                port: 3,
                on: false,
                historical: false,
            }))
        );
        screen.update(inventory());
        assert_eq!(screen.selection.selected(), None);
        screen.request_power(false);
        assert!(screen.pending.is_none());
        screen.update(inventory());
        assert_eq!(screen.selection.selected(), None);
    }

    #[test]
    fn hub_selection_wraps_without_an_aggregate_scope() {
        let mut screen = Screen::new();
        screen.update(two_hub_inventory());
        for forward in [true, false] {
            for serial in ["YK-B", "YK-A", "YK-B", "YK-A"] {
                screen.cycle_filter(forward);
                assert_eq!(
                    screen.port_filter.as_deref(),
                    Some(format!("ykush3:{serial}").as_str())
                );
                assert_eq!(screen.count(), 1);
                assert_eq!(screen.selected_key(), Some(format!("ykush3:{serial}:3")));
            }
        }
        let view = rendered(&mut screen);
        assert!(!view.contains("All hubs"));
        assert!(!view.contains("Combined display"));
        assert!(view.contains("Port 3"));
    }

    #[test]
    fn removed_selected_hub_does_not_retarget_selection() {
        let mut screen = Screen::new();
        screen.update(two_hub_inventory());
        let mut remaining = two_hub_inventory();
        remaining.ports.retain(
            |port| !matches!(&port.controller, Controller::Ykush3 { serial } if serial == "YK-A"),
        );
        screen.update(remaining.clone());
        assert_eq!(screen.port_filter.as_deref(), Some("ykush3:YK-A"));
        assert_eq!(screen.count(), 0);
        screen.request_power(false);
        screen.request_all_power(false);
        assert!(screen.pending.is_none());
        screen.update(remaining);
        assert_eq!(screen.selection.selected(), None);
        screen.cycle_filter(true);
        assert_eq!(screen.port_filter.as_deref(), Some("ykush3:YK-B"));
    }

    #[test]
    fn confirmation_names_exact_ykush_serial_and_physical_port() {
        let mut screen = Screen::new();
        screen.update(two_hub_inventory());
        screen.request_power(true);
        let confirmation = rendered(&mut screen);
        assert!(confirmation.contains("YKUSH3 serial YK-A"));
        assert!(confirmation.contains("physical port 3"));
    }

    #[test]
    fn unknown_ykush_state_cannot_create_power_request() {
        let mut unknown = two_hub_inventory();
        unknown.ports[0].reported_power = None;
        let mut screen = Screen::new();
        screen.update(unknown);
        screen.request_power(false);
        assert!(screen.pending.is_none());
        assert!(screen.status.contains("unknown"));
    }

    #[test]
    fn power_requires_fresh_selected_port_and_refresh_invalidates_confirmation() {
        let mut screen = Screen::new();
        screen.update(inventory());
        screen.request_power(false);
        assert_eq!(
            screen.pending,
            Some(PowerAction::Single(PowerRequest {
                controller: Controller::Uhubctl,
                hub: "1-2".into(),
                port: 3,
                on: false,
                historical: false,
            }))
        );
        screen.pending = None;
        screen.fresh = false;
        screen.request_power(false);
        assert!(
            screen.pending.is_none(),
            "stale inventory cannot control power"
        );
        screen.fresh = true;
        screen.request_power(true);
        assert_eq!(
            screen.pending,
            Some(PowerAction::Single(PowerRequest {
                controller: Controller::Uhubctl,
                hub: "1-2".into(),
                port: 3,
                on: true,
                historical: false,
            }))
        );
        screen.update(inventory());
        assert!(
            screen.pending.is_none(),
            "refresh invalidates pending confirmation"
        );
        let mut unknown = inventory();
        unknown.ports[0].reported_power = None;
        screen.update(unknown);
        screen.request_power(false);
        assert!(
            screen.pending.is_none(),
            "unknown switch report cannot control port"
        );
    }

    #[test]
    fn remembered_device_requires_current_port_and_warns_about_historical_label() {
        let mut remembered = inventory();
        remembered.devices[0].present = false;
        let mut screen = Screen::new();
        screen.update(remembered.clone());
        screen.request_power(true);
        assert_eq!(
            screen.pending,
            Some(PowerAction::Single(PowerRequest {
                controller: Controller::Uhubctl,
                hub: "1-2".into(),
                port: 3,
                on: true,
                historical: true,
            }))
        );
        remembered.ports.clear();
        screen.update(remembered);
        screen.request_power(false);
        assert!(
            screen.pending.is_none(),
            "cached position is not a cached power capability"
        );
    }

    #[test]
    fn hotplug_preserves_physical_port_not_reused_row_number() {
        let mut screen = Screen::new();
        screen.update(inventory());
        let mut changed = inventory();
        changed.ports.insert(
            0,
            Port {
                number: 1,
                ..changed.ports[0].clone()
            },
        );
        screen.update(changed.clone());
        assert_eq!(screen.selection.selected(), Some(1));
        assert_eq!(screen.selected_key().as_deref(), Some("uhubctl:1-2:3"));
        changed.ports.retain(|port| port.number != 3);
        screen.update(changed);
        assert_eq!(screen.selection.selected(), None);
        screen.request_power(false);
        assert!(screen.pending.is_none());
    }
    #[test]
    fn inventory_hides_unrelated_usb_without_hiding_power_ports() {
        let mut plugged = inventory();
        for (key, vid, pid) in [
            ("keyboard", 0x046d, 0xc31c),
            ("hub", 0x2109, 0x2817),
            ("other-nordic", 0x1915, 0xffff),
            ("probe", 0x1366, 0x1051),
        ] {
            plugged.devices.push(Device {
                name: key.into(),
                vid,
                pid,
                serial: None,
                present: true,
                location: key.into(),
            });
        }
        let mut screen = Screen::new();
        screen.update(plugged);
        let visible: Vec<_> = screen
            .inventory
            .as_ref()
            .unwrap()
            .devices
            .iter()
            .map(|device| device.name.as_str())
            .collect();
        assert_eq!(visible, ["device", "probe"]);
        assert_eq!(screen.selected_key().as_deref(), Some("uhubctl:1-2:3"));
    }

    fn full_hubs() -> Inventory {
        let mut found = two_hub_inventory();
        let bases = std::mem::take(&mut found.ports);
        found.ports = bases
            .into_iter()
            .flat_map(|base| {
                (1..=3).map(move |number| Port {
                    number,
                    ..base.clone()
                })
            })
            .collect();
        found
    }

    #[test]
    fn explicit_all_on_and_off_do_not_infer_direction_from_state() {
        let mut screen = Screen::new();
        screen.update(full_hubs());
        screen.request_all_power(true);
        let Some(PowerAction::All(requests)) = &screen.pending else {
            panic!("mixed ports require a confirmed all-on request");
        };
        let targets: Vec<_> = requests
            .iter()
            .map(|request| {
                let Controller::Ykush3 { serial } = &request.controller else {
                    panic!("fixture has only YKUSH3 controllers");
                };
                (
                    serial.as_str(),
                    request.hub.as_str(),
                    request.port,
                    request.on,
                )
            })
            .collect();
        assert_eq!(
            targets,
            [
                ("YK-A", "1-2", 1, true),
                ("YK-A", "1-2", 2, true),
                ("YK-A", "1-2", 3, true),
            ]
        );
        screen.request_all_power(false);
        assert!(
            screen
                .pending
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .all(|request| !request.on)
        );
        let mut on = full_hubs();
        for port in &mut on.ports {
            port.reported_power = Some(true);
        }
        screen.update(on);
        assert!(
            screen.pending.is_none(),
            "refresh cancels the captured batch"
        );
        screen.request_all_power(false);
        let Some(PowerAction::All(requests)) = &screen.pending else {
            panic!("powered ports require a confirmed all-off request");
        };
        assert_eq!(requests.len(), 3);
        assert!(requests.iter().all(|request| !request.on));
        screen.request_all_power(true);
        assert!(
            screen
                .pending
                .as_ref()
                .unwrap()
                .requests()
                .iter()
                .all(|request| request.on)
        );
    }

    #[test]
    fn hub_filter_limits_bulk_targets_but_keeps_other_board_visible() {
        let mut screen = Screen::new();
        let mut found = full_hubs();
        found.ports[5].reported_power = None;
        screen.update(found);
        let view = rendered(&mut screen);
        assert!(view.contains("YKUSH3 YK-A @ 1-2"));
        assert!(view.contains("YKUSH3 YK-B @ 1-3"));
        screen.request_all_power(true);
        let Some(PowerAction::All(requests)) = &screen.pending else {
            panic!("unknown state on another hub must not block this filter");
        };
        assert_eq!(
            requests
                .iter()
                .map(|request| request.port)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(requests.iter().all(|request| request.controller
            == Controller::Ykush3 {
                serial: "YK-A".into()
            }
            && request.hub == "1-2"
            && request.on));
    }

    #[test]
    fn global_commands_include_both_hubs_and_refuse_unknown_remote_state() {
        let mut screen = Screen::new();
        screen.update(full_hubs());
        for on in [true, false] {
            screen.request_hubs_power(on, true);
            let requests = screen
                .pending
                .as_ref()
                .expect("global confirmation")
                .requests();
            assert_eq!(
                requests
                    .iter()
                    .map(|r| (r.hub.as_str(), r.port, r.on))
                    .collect::<Vec<_>>(),
                [
                    ("1-2", 1, on),
                    ("1-2", 2, on),
                    ("1-2", 3, on),
                    ("1-3", 1, on),
                    ("1-3", 2, on),
                    ("1-3", 3, on)
                ]
            );
        }
        let mut found = full_hubs();
        found.ports[5].reported_power = None;
        screen.update(found);
        screen.request_hubs_power(false, true);
        assert!(screen.pending.is_none());
    }

    #[test]
    fn all_port_commands_require_freshness_known_states_and_ykush_targets() {
        for case in ["stale", "unknown", "empty", "generic"] {
            let mut screen = Screen::new();
            let mut found = if case == "generic" {
                inventory()
            } else {
                full_hubs()
            };
            if case == "unknown" {
                found.ports[0].reported_power = None;
            }
            if case == "empty" {
                found.ports.clear();
            }
            screen.update(found);
            screen.fresh = case != "stale";
            screen.request_all_power(false);
            assert!(
                screen.pending.is_none(),
                "{case} inventory must not create a batch"
            );
        }
    }

    #[test]
    fn short_terminal_shows_both_boards_and_reviewable_bulk_confirmation() {
        let mut screen = Screen::new();
        screen.update(full_hubs());
        let mut terminal = Terminal::new(TestBackend::new(65, 19)).expect("test terminal");
        terminal
            .draw(|frame| draw(frame, &mut screen, false))
            .expect("draw boards");
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("YK-A @ 1-2"));
        assert!(text.contains("YK-B @ 1-3"));
        assert!(text.contains(">[1:OFF"));
        screen.request_all_power(true);
        screen.confirmation_selection.select(Some(2));
        terminal
            .draw(|frame| draw(frame, &mut screen, false))
            .expect("draw confirmation");
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(text.contains("Set all 3 YKUSH3 ports ON?"));
        assert!(text.contains("YKUSH3 serial YK-A"));
        assert!(!text.contains("YKUSH3 serial YK-B"));
        assert!(text.contains("physical port 3"));
        assert!(text.contains("y: confirm"));
        assert!(text.contains("q: quit"));
    }
}
