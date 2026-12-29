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
