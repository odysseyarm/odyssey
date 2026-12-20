//! Draws the YKUSH3 boards of the `devices` console, with the power state of each socket.

use std::collections::HashSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use super::backend::{Controller, Inventory, Port};
use super::power::PowerAction;

pub(super) fn count(inventory: &Inventory) -> usize {
    inventory
        .ports
        .iter()
        .filter_map(|port| match &port.controller {
            Controller::Ykush3 { serial } => Some((serial.as_str(), port.hub.as_str())),
            Controller::Uhubctl => None,
        })
        .collect::<HashSet<_>>()
        .len()
}

pub(super) fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    inventory: &Inventory,
    selected: Option<&Port>,
    pending: Option<&PowerAction>,
    fresh: bool,
) {
    let boards = boards(inventory);
    if boards.is_empty() || area.is_empty() {
        return;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .title("YKUSH3 boards");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let available = usize::from(inner.height).saturating_sub(usize::from(!fresh));
    if inner.width < 25 || available < boards.len().saturating_mul(4) {
        frame.render_widget(
            Paragraph::new(format!(
                "Resize to show all {} boards\nNeed {} rows and 27 columns in this pane",
                boards.len(),
                boards.len().saturating_mul(4) + 2 + usize::from(!fresh),
            ))
            .wrap(ratatui::widgets::Wrap { trim: false }),
            inner,
        );
        return;
    }
    let compact = available < boards.len().saturating_mul(6);
    let mut lines = Vec::new();
    if !fresh {
        lines.push(Line::from(Span::styled(
            "STALE — states unknown",
            Style::default().add_modifier(Modifier::BOLD),
        )));
    }
    for board in &boards {
        let active = selected
            .is_some_and(|port| port.controller == *board.controller && port.hub == board.hub);
        lines.push(
            Line::from(format!("YKUSH3 {} @ {}", board.serial, board.hub)).style(if active {
                Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default()
            }),
        );
        let mut sockets = [String::new(), String::new(), String::new()];
        for number in 1..=3 {
            let highlighted = pending.is_some_and(|action| {
                action.requests().iter().any(|request| {
                    request.controller == *board.controller
                        && request.hub == board.hub
                        && request.port == number
                })
            }) || pending.is_none()
                && selected.is_some_and(|port| {
                    port.number == number
                        && port.hub == board.hub
                        && port.controller == *board.controller
                });
            let state = if fresh {
                board.ports[usize::from(number - 1)]
                    .and_then(|port| port.reported_power)
                    .map_or("?", |on| if on { "ON" } else { "OFF" })
            } else {
                "?"
            };
            sockets[usize::from(3 - number)] = if highlighted {
                format!(">[{number}:{state:<3}]")
            } else {
                format!(" [{number}:{state:<3}]")
            };
        }
        if compact {
            let [top, middle, bottom] = sockets;
            lines.push(socket_line("┌──────────────┐ ", top));
            lines.push(socket_line("│              │ ", middle));
            lines.push(socket_line("└ HOST ────────┘ ", bottom));
        } else {
            lines.push(Line::from("┌──────────────┐"));
            let [top, middle, bottom] = sockets;
            lines.push(socket_line("│              │ ", top));
            lines.push(socket_line("│              │ ", middle));
            lines.push(socket_line("│              │ ", bottom));
            lines.push(Line::from("└ HOST ────────┘"));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn socket_line(prefix: &'static str, socket: String) -> Line<'static> {
    let style = if socket.starts_with('>') {
        Style::default().add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::default()
    };
    Line::from(vec![Span::raw(prefix), Span::styled(socket, style)])
}

struct Board<'a> {
    serial: &'a str,
    hub: &'a str,
    controller: &'a Controller,
    ports: [Option<&'a Port>; 3],
}

fn boards(inventory: &Inventory) -> Vec<Board<'_>> {
    let mut boards: Vec<Board<'_>> = Vec::new();
    for port in &inventory.ports {
        let Controller::Ykush3 { serial } = &port.controller else {
            continue;
        };
        if let Some(board) = boards
            .iter_mut()
            .find(|board| board.serial == serial && board.hub == port.hub)
        {
            if let Some(index) = port
                .number
                .checked_sub(1)
                .map(usize::from)
                .filter(|&index| index < 3)
            {
                board.ports[index] = Some(port);
            }
        } else {
            // Yepkit's top view numbers the sockets 3, 2, 1 from top to bottom, with the host
            // connector at the lower left:
            // https://www.yepkit.com/uploads/images/cce26_YKUSH3_top.png
            let mut ports = [None; 3];
            if let Some(index) = port
                .number
                .checked_sub(1)
                .map(usize::from)
                .filter(|&index| index < 3)
            {
                ports[index] = Some(port);
            }
            boards.push(Board {
                serial,
                hub: &port.hub,
                controller: &port.controller,
                ports,
            });
        }
    }
    boards
}
#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::style::Modifier;

    use super::{count, draw};
    use crate::devices::backend::{Controller, Inventory, Port};
    use crate::devices::power::{PowerAction, PowerRequest};

    fn inventory() -> Inventory {
        let ports = [
            ("A", "1-1", 3),
            ("A", "1-1", 2),
            ("A", "1-1", 1),
            ("B", "1-2", 3),
            ("B", "1-2", 2),
            ("B", "1-2", 1),
        ]
        .into_iter()
        .map(|(serial, hub, number)| Port {
            hub: hub.to_owned(),
            controller: Controller::Ykush3 {
                serial: serial.to_owned(),
            },
            number,
            reported_power: Some(number != 2),
            description: String::new(),
        })
        .collect();
        Inventory {
            devices: Vec::new(),
            ports,
            power_status: String::new(),
        }
    }

    fn render(
        inventory: &Inventory,
        selected: Option<&Port>,
        pending: Option<&PowerAction>,
        fresh: bool,
        height: u16,
    ) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(48, height)).unwrap();
        terminal
            .draw(|frame| {
                draw(
                    frame,
                    Rect::new(0, 0, 48, height),
                    inventory,
                    selected,
                    pending,
                    fresh,
                );
            })
            .unwrap();
        terminal
    }

    fn text(terminal: &Terminal<TestBackend>) -> String {
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
        }
        text
    }

    #[test]
    fn shows_both_hubs_and_physical_socket_order_compactly() {
        let inventory = inventory();
        assert_eq!(count(&inventory), 2);
        let terminal = render(&inventory, None, None, true, 10);
        let text = text(&terminal);
        assert!(text.contains("A @ 1-1"));
        assert!(text.contains("B @ 1-2"));
        let top = text.find("3:ON").unwrap();
        let middle = text.find("2:OFF").unwrap();
        let bottom = text.find("1:ON").unwrap();
        assert!(top < middle && middle < bottom);
        assert!(text.contains("HOST"));
    }

    #[test]
    fn highlights_selected_same_number_only_on_matching_serial() {
        let inventory = inventory();
        let selected = inventory
            .ports
            .iter()
            .find(|port| {
                port.number == 2
                    && matches!(&port.controller, Controller::Ykush3 { serial } if serial == "A")
            })
            .unwrap();
        let terminal = render(&inventory, Some(selected), None, true, 20);
        let buffer = terminal.backend().buffer();
        let highlighted: Vec<_> = buffer
            .content
            .iter()
            .filter(|cell| cell.symbol().contains('>'))
            .collect();
        assert_eq!(highlighted.len(), 1);
        assert!(highlighted[0].style().add_modifier.contains(Modifier::BOLD));
        assert!(
            highlighted[0]
                .style()
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        assert!(text(&terminal).contains(">[2:OFF"));
        for (label, active) in [("YKUSH3 A", true), ("YKUSH3 B", false)] {
            let row = (0..buffer.area.height)
                .find(|y| {
                    (0..buffer.area.width)
                        .map(|x| buffer[(x, *y)].symbol())
                        .collect::<String>()
                        .contains(label)
                })
                .unwrap();
            assert_eq!(
                buffer[(1, row)]
                    .style()
                    .add_modifier
                    .contains(Modifier::UNDERLINED),
                active
            );
        }
    }

    #[test]
    fn pending_batch_highlights_only_snapshotted_targets() {
        let inventory = inventory();
        let pending = PowerAction::All(vec![PowerRequest {
            controller: Controller::Ykush3 {
                serial: "B".to_owned(),
            },
            hub: "1-2".to_owned(),
            port: 1,
            on: false,
            historical: false,
        }]);
        let terminal = render(&inventory, None, Some(&pending), true, 20);
        let text = text(&terminal);
        assert!(text.contains(">[1:ON"));
        assert!(!text.contains(">[2:"));
    }

    #[test]
    fn stale_and_missing_states_are_unknown() {
        let mut inventory = inventory();
        inventory.ports.retain(|port| port.number != 2);
        let terminal = render(&inventory, None, None, false, 20);
        let text = text(&terminal);
        assert!(text.contains("STALE"));
        assert!(text.contains("1:?"));
        assert!(text.contains("2:?"));
    }

    #[test]
    fn insufficient_space_reports_all_boards_instead_of_hiding_one() {
        let inventory = inventory();
        let terminal = render(&inventory, None, None, true, 6);
        let text = text(&terminal);
        assert!(text.contains("Resize to show all 2 boards"));
        assert!(!text.contains("A @ 1-1"));
        assert!(!text.contains("B @ 1-2"));
    }
}
