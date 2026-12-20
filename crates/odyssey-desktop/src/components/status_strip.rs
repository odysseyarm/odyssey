//! The status strip in the context bar: one mark per tracker, dongle and accessory while they
//! fit, and one pill per kind for the largest kinds once they do not.

use std::cell::Cell;
use std::rc::Rc;

use gpui::component::tooltip::Tooltip;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Bounds, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Rgba, SharedString, StatefulInteractiveElement as _, Styled as _, Window, canvas, div, px,
};
use odyssey_hub_common::accessory::{AccessoryConnectionState, AccessoryType};
use odyssey_hub_common::device::DfuMode;

use crate::hub::Hub;
use crate::theme::Palette;
use crate::views::{device_label_in, dongle_message, gate_message};

/// Width one mark takes in the strip: 16 px plus the 4 px gap.
const MARK_WIDTH: f32 = 20.0;

/// How an item is doing, from least to most in need of attention. A kind shows its worst.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Health {
    /// Paired and waiting by design, like a marker board nobody needs lit.
    Idle,
    Fine,
    Connecting,
    /// Works only after someone acts: a firmware or app update, or a USB cable.
    NeedsAction,
    /// An error: it cannot be reached or its radio is gone.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Tracker,
    Dongle,
    Marker,
    Accessory,
}

impl Kind {
    fn plural(self) -> &'static str {
        match self {
            Self::Tracker => "Trackers",
            Self::Dongle => "Dongles",
            Self::Marker => "Markers",
            Self::Accessory => "Accessories",
        }
    }

    /// Whether the Accessories page, not Devices, is where this kind is managed.
    pub(crate) fn on_accessories_page(self) -> bool {
        matches!(self, Self::Marker | Self::Accessory)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub kind: Kind,
    pub label: String,
    pub health: Health,
    /// The specific problem, shown on hover.
    pub detail: Option<String>,
}

impl Item {
    fn summary(&self) -> String {
        let state = describe(self.kind, self.health);
        match &self.detail {
            Some(detail) => format!("{}: {state}. {detail}", self.label),
            None => format!("{}: {state}", self.label),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Mark(Item),
    Group(Kind, Vec<Item>),
}

/// Opens the page that manages a kind.
pub(crate) type Open = Rc<dyn Fn(Kind, &mut Window, &mut App)>;

/// Everything the hub reports, in a stable order so marks do not move between frames.
pub(crate) fn items(hub: &Hub) -> Vec<Item> {
    let mut items: Vec<Item> = hub
        .devices
        .iter()
        .map(|device| {
            let (health, detail) = if let Some(message) = gate_message(device.gate) {
                (Health::NeedsAction, Some(message.to_owned()))
            } else if device.dfu != DfuMode::None && !device.control {
                (
                    Health::NeedsAction,
                    Some("In update mode. Finish or restart its firmware update on the Devices page.".to_owned()),
                )
            } else {
                (Health::Fine, None)
            };
            Item {
                kind: Kind::Tracker,
                label: device_label_in(device, &hub.devices),
                health,
                detail,
            }
        })
        .collect();
    items.extend(hub.dongles.iter().map(|dongle| {
        let detail = dongle_message(dongle.state);
        Item {
            kind: Kind::Dongle,
            label: format!("Dongle {}", dongle.id),
            health: if detail.is_some() {
                Health::NeedsAction
            } else {
                Health::Fine
            },
            detail: detail.map(str::to_owned),
        }
    }));
    let mut accessories: Vec<_> = hub.accessories.iter().collect();
    accessories.sort_by_key(|(address, _)| **address);
    for (address, (info, _)) in accessories {
        if info.ty == AccessoryType::MarkerControlBoard
            && !crate::hub::marker_present(&hub.accessory_radios, *address)
        {
            continue;
        }
        let connection = hub
            .accessory_radios
            .iter()
            .flat_map(|radio| &radio.connections)
            .find(|connection| connection.address == *address);
        let health = match connection.map(|connection| connection.state) {
            Some(AccessoryConnectionState::Connected) => Health::Fine,
            Some(AccessoryConnectionState::Connecting) => Health::Connecting,
            Some(AccessoryConnectionState::Failed | AccessoryConnectionState::RadioUnavailable) => {
                Health::Failed
            }
            Some(AccessoryConnectionState::Idle) | None => Health::Idle,
        };
        items.push(Item {
            kind: if info.ty == AccessoryType::MarkerControlBoard {
                Kind::Marker
            } else {
                Kind::Accessory
            },
            label: info.name.clone(),
            health,
            detail: (health == Health::Failed)
                .then(|| connection.and_then(|connection| connection.error.clone()))
                .flatten(),
        });
    }
    items
}

/// One mark per item while they fit in `width` pixels. Otherwise the kind with the most items
/// collapses into a pill, then the next, until the rest fit or only one-item kinds remain.
pub(crate) fn layout(items: Vec<Item>, width: f32) -> Vec<Entry> {
    let mut kinds: Vec<(Kind, Vec<Item>, bool)> = Vec::new();
    for item in items {
        match kinds.iter_mut().find(|(kind, ..)| *kind == item.kind) {
            Some((_, members, _)) => members.push(item),
            None => kinds.push((item.kind, vec![item], false)),
        }
    }
    kinds.sort_by_key(|(kind, ..)| *kind);
    let used = |kinds: &[(Kind, Vec<Item>, bool)]| -> f32 {
        kinds
            .iter()
            .map(|(kind, members, collapsed)| {
                if *collapsed {
                    pill_width(*kind, members.len())
                } else {
                    members.len() as f32 * MARK_WIDTH
                }
            })
            .sum()
    };
    while used(&kinds) > width {
        let Some(largest) = kinds
            .iter_mut()
            .filter(|(kind, members, collapsed)| {
                !*collapsed && members.len() as f32 * MARK_WIDTH > pill_width(*kind, members.len())
            })
            .max_by_key(|(_, members, _)| members.len())
        else {
            break;
        };
        largest.2 = true;
    }
    let mut entries = Vec::new();
    for (kind, members, collapsed) in kinds {
        if collapsed {
            entries.push(Entry::Group(kind, members));
        } else {
            entries.extend(members.into_iter().map(Entry::Mark));
        }
    }
    entries
}

fn entries_width(entries: &[Entry]) -> f32 {
    entries
        .iter()
        .map(|entry| match entry {
            Entry::Mark(_) => MARK_WIDTH,
            Entry::Group(kind, members) => pill_width(*kind, members.len()),
        })
        .sum()
}

/// Estimates the pill's width from its character count at the strip's 12 px text instead of
/// shaping it.
///
/// A kind may therefore collapse a few pixels early. Shaping the text would fix that if it ever
/// shows.
fn pill_width(kind: Kind, count: usize) -> f32 {
    let chars = kind.plural().len() + 1 + count.to_string().len();
    // Mark, gap, 16 px of padding, the bar's gap, and about 7 px per character.
    8.0 + 4.0 + 16.0 + 4.0 + chars as f32 * 7.0
}

fn describe(kind: Kind, health: Health) -> &'static str {
    match (kind, health) {
        (_, Health::Fine) => "connected",
        (_, Health::Idle) => "ready",
        (_, Health::Connecting) => "connecting",
        (_, Health::NeedsAction) => "needs attention",
        (_, Health::Failed) => "error",
    }
}

/// Failures and needed actions carry a symbol as well as a color, so they read without color.
fn mark(health: Health, p: &Palette) -> AnyElement {
    let symbol = |text: &'static str, color: Rgba| {
        div()
            .text_xs()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(color)
            .child(text)
            .into_any_element()
    };
    match health {
        Health::Failed => symbol("✕", p.danger),
        Health::NeedsAction => symbol("!", p.warning),
        Health::Connecting => div().size_2().rounded_full().bg(p.info).into_any_element(),
        Health::Fine => div()
            .size_2()
            .rounded_full()
            .bg(p.success)
            .into_any_element(),
        Health::Idle => div()
            .size_2()
            .rounded_full()
            .bg(p.fg_faint)
            .into_any_element(),
    }
}

/// Renders the strip into the space the bar leaves it.
///
/// The strip measures that space while it paints and stores it in `width`, and a change redraws
/// the window so the layout uses it. Its minimum width is its most collapsed form, so a bar too
/// narrow for that wraps it to a line of its own instead of clipping it.
pub(crate) fn render(
    items: Vec<Item>,
    width: &Rc<Cell<f32>>,
    p: &Palette,
    open: &Open,
) -> impl IntoElement {
    let narrowest = entries_width(&layout(items.clone(), 0.0));
    let entries = layout(items, width.get());
    let measured = Rc::clone(width);
    div()
        .relative()
        .flex_1()
        .min_w(px(narrowest))
        .overflow_hidden()
        .flex()
        .justify_end()
        .items_center()
        .gap_1()
        .child(
            canvas(
                move |bounds: Bounds<Pixels>, window: &mut Window, _: &mut App| {
                    let available = f32::from(bounds.size.width);
                    if (available - measured.get()).abs() >= 1.0 {
                        measured.set(available);
                        window.refresh();
                    }
                },
                |_, (), _, _| {},
            )
            .absolute()
            .inset_0(),
        )
        .children(entries.into_iter().enumerate().map(|(index, entry)| {
            let (kind, health, label, tip, text) = match entry {
                Entry::Mark(item) => {
                    let summary = item.summary();
                    (item.kind, item.health, summary.clone(), summary, None)
                }
                Entry::Group(kind, mut members) => {
                    let worst = members
                        .iter()
                        .map(|item| item.health)
                        .max()
                        .unwrap_or(Health::Idle);
                    members.sort_by_key(|item| std::cmp::Reverse(item.health));
                    let mut counts = Vec::new();
                    for health in [
                        Health::Failed,
                        Health::NeedsAction,
                        Health::Connecting,
                        Health::Fine,
                        Health::Idle,
                    ] {
                        let count = members.iter().filter(|item| item.health == health).count();
                        if count > 0 {
                            counts.push(format!("{count} {}", describe(kind, health)));
                        }
                    }
                    let heading =
                        format!("{} {}: {}", members.len(), kind.plural(), counts.join(", "));
                    let problems: Vec<_> = members
                        .iter()
                        .filter(|item| item.health >= Health::Connecting)
                        .map(Item::summary)
                        .collect();
                    let tip = if problems.is_empty() {
                        heading.clone()
                    } else {
                        format!("{heading}\n{}", problems.join("\n"))
                    };
                    (
                        kind,
                        worst,
                        heading,
                        tip,
                        Some(format!("{} {}", kind.plural(), members.len())),
                    )
                }
            };
            let tip = SharedString::from(tip);
            let open = Rc::clone(open);
            div()
                .id(SharedString::from(format!("status-{index}")))
                .role(gpui::Role::Button)
                .aria_label(SharedString::from(label))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .gap_1()
                .min_w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .cursor_pointer()
                .hover(|this| this.bg(p.surface_hover))
                .child(mark(health, p))
                .when_some(text, |this, text| {
                    this.px_2()
                        .bg(p.surface_alt)
                        .text_xs()
                        .text_color(p.fg_muted)
                        .child(text)
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_click(move |_, window, cx| open(kind, window, cx))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind) -> Item {
        Item {
            kind,
            label: String::new(),
            health: Health::Fine,
            detail: None,
        }
    }

    #[test]
    fn everything_is_a_mark_while_it_fits() {
        let items = vec![item(Kind::Tracker), item(Kind::Dongle), item(Kind::Marker)];
        let entries = layout(items, 3.0 * MARK_WIDTH);
        assert!(entries.iter().all(|entry| matches!(entry, Entry::Mark(_))));
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn the_largest_kind_collapses_first_and_small_kinds_stay_marks() {
        let mut items: Vec<_> = (0..12).map(|_| item(Kind::Tracker)).collect();
        items.extend([item(Kind::Dongle), item(Kind::Dongle), item(Kind::Marker)]);
        let entries = layout(items, 200.0);
        assert!(matches!(&entries[0], Entry::Group(Kind::Tracker, members) if members.len() == 12));
        assert_eq!(entries.len(), 4);
        assert!(
            entries[1..]
                .iter()
                .all(|entry| matches!(entry, Entry::Mark(_)))
        );
    }
}
