//! Every way this computer reaches trackers and accessories: each Odyssey dongle and its own
//! Bluetooth, with what it carries, its firmware, and the buttons to pair and forget.

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, IntoElement as _, div};
use odyssey_hub_client::client::DongleInfo;
use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryRadioInfo};

use super::grid::Tile;
use super::sheet::{Sheet, fact};
use super::{DevicesView, Open};
use crate::components::art::{self, picture};
use crate::components::firmware_update::dongle_updates;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::theme::Palette;
use crate::views::accessories::radios::{connection_name, radio_error_summary, radio_value};
use crate::views::device_label::{bonded_tracker_name, format_address};
use crate::views::dongle_message;

/// One tile: a Bluetooth radio, a dongle, or a dongle the hub
/// lists as a radio.
struct Connection<'a> {
    radio: AccessoryRadio,
    info: Option<&'a AccessoryRadioInfo>,
    dongle: Option<&'a DongleInfo>,
}

/// Dongles first, by id, then the computer's radios. A dongle the hub cannot use yet is listed
/// from its dongle record, and one in update mode from `updating`, the ids its updates know.
fn connections<'a>(
    radios: &'a [AccessoryRadioInfo],
    dongles: &'a [DongleInfo],
    updating: &'a [String],
) -> Vec<Connection<'a>> {
    let mut ids: BTreeSet<&str> = dongles
        .iter()
        .map(|dongle| dongle.id.as_str())
        .chain(radios.iter().filter_map(|info| match &info.radio {
            AccessoryRadio::Dongle { id } => Some(id.as_str()),
            _ => None,
        }))
        .collect();
    for id in updating {
        if !ids.iter().any(|listed| listed.eq_ignore_ascii_case(id)) {
            ids.insert(id);
        }
    }
    let mut list: Vec<_> = ids
        .into_iter()
        .map(|id| Connection {
            radio: AccessoryRadio::Dongle { id: id.into() },
            info: radios.iter().find(
                |info| matches!(&info.radio, AccessoryRadio::Dongle { id: radio } if radio == id),
            ),
            dongle: dongles.iter().find(|dongle| dongle.id == id),
        })
        .collect();
    list.extend(
        radios
            .iter()
            .filter(|info| !matches!(info.radio, AccessoryRadio::Dongle { .. }))
            .map(|info| Connection {
                radio: info.radio.clone(),
                info: Some(info),
                dongle: None,
            }),
    );
    list
}

fn tracker_summary(dongle: &DongleInfo) -> &'static str {
    if dongle.bonded_trackers.is_empty() {
        "No tracker paired"
    } else if dongle.connected_devices.is_empty() {
        "Tracker not connected"
    } else {
        "Tracker connected"
    }
}

/// What a dongle or this computer's Bluetooth says about itself.
struct State {
    working: bool,
    problems: Vec<String>,
}

fn state(connection: &Connection<'_>, updating: bool) -> State {
    let message = connection
        .dongle
        .and_then(|dongle| dongle_message(dongle.state));
    let mut problems: Vec<String> = message
        // The update says the same thing.
        .filter(|_| !updating)
        .map(Into::into)
        .into_iter()
        .collect();
    if let Some(info) = connection.info {
        if let Some(error) = &info.error {
            problems.push(radio_error_summary(&connection.radio, error).into_owned());
        } else if !info.available && connection.dongle.is_some() {
            problems.push("Odyssey can't use this dongle right now.".into());
        } else if !info.accessory_supported && connection.dongle.is_some() {
            problems
                .push("To pair accessories with this dongle, update its firmware first.".into());
        }
    }
    State {
        working: connection.dongle.is_some() && message.is_none(),
        problems,
    }
}

impl DevicesView {
    /// Runs `with` with every connection, its name and its firmware update.
    fn with_connections<T>(
        &self,
        p: &Palette,
        cx: &mut Context<'_, Self>,
        mut with: impl FnMut(
            &Self,
            &Connection<'_>,
            String,
            Option<AnyElement>,
            &mut Context<'_, Self>,
        ) -> Option<T>,
    ) -> Vec<T> {
        let (radios, dongles) = {
            let hub = self.hub.read(cx);
            (hub.accessory_radios.clone(), hub.dongles.clone())
        };
        let mut updates: Vec<_> =
            dongle_updates(&self.manager, self.manifest.read(cx).manifest.as_ref(), p)
                .into_iter()
                .map(|update| (update.id, Some(update.content)))
                .collect();
        let updating: Vec<String> = updates.iter().map(|(id, _)| id.clone()).collect();
        let list = connections(&radios, &dongles, &updating);
        let ids: Vec<String> = list
            .iter()
            .filter_map(|connection| match &connection.radio {
                AccessoryRadio::Dongle { id } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let mut results = Vec::new();
        for connection in list {
            let name = connection_name(&connection.radio, |id| {
                self.hub
                    .read(cx)
                    .dongle_name_among(id, ids.iter().map(String::as_str))
            });
            let update = match &connection.radio {
                AccessoryRadio::Dongle { id } => updates
                    .iter_mut()
                    .find(|(updated, _)| updated.eq_ignore_ascii_case(id))
                    .and_then(|(_, content)| content.take()),
                _ => None,
            };
            results.extend(with(self, &connection, name, update, cx));
        }
        results
    }

    pub(super) fn connection_tiles(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Vec<Tile> {
        self.with_connections(p, cx, |_, connection, name, update, _| {
            let State { working, problems } = state(connection, update.is_some());
            let dongle = connection.dongle.filter(|_| working);
            let connected = dongle.is_some_and(|dongle| !dongle.connected_devices.is_empty());
            let first = if !problems.is_empty() {
                ui::status(Icon::Warning, p.warning_ink, "Needs attention", p)
            } else if let Some(dongle) = dongle {
                let (glyph, ink) = if connected {
                    (Icon::Check, p.success_ink)
                } else {
                    (Icon::Info, p.fg_muted)
                };
                ui::status(glyph, ink, tracker_summary(dongle), p)
            } else if connection.info.is_some_and(|info| info.available) {
                ui::status(Icon::Check, p.success_ink, "On", p)
            } else if connection.info.is_some() {
                // Many computers have no Bluetooth, and a dongle does the same.
                ui::status(Icon::Info, p.fg_muted, "Not available", p)
            } else {
                ui::status(Icon::Info, p.fg_muted, "Starting…", p)
            };
            let accessories = connection.info.map_or(0, |info| info.connected_accessories);
            let drawing = if matches!(connection.radio, AccessoryRadio::Dongle { .. }) {
                picture(art::Device::Dongle, 190.0).into_any_element()
            } else {
                icon(Icon::Bluetooth, 84.0, p.fg_faint).into_any_element()
            };
            Some(Tile {
                id: radio_value(&connection.radio).into(),
                name,
                drawing,
                states: vec![first],
                note: if update.is_some() {
                    Some("Firmware update".into())
                } else {
                    match accessories {
                        0 => None,
                        1 => Some("1 accessory connected".into()),
                        several => Some(format!("{several} accessories connected")),
                    }
                },
                opens: Open::Connection(connection.radio.clone()),
                zero: None,
            })
        })
    }

    /// The name of a dongle or of this computer's Bluetooth, and what its page shows. `None` once
    /// it is gone.
    pub(super) fn connection_sheet(
        &self,
        radio: &AccessoryRadio,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<(String, Sheet)> {
        self.with_connections(p, cx, |this, connection, name, update, cx| {
            if connection.radio != *radio {
                return None;
            }
            let State { working, problems } = state(connection, update.is_some());
            let dongle = connection.dongle.filter(|_| working);
            let mut facts = Vec::new();
            if let Some(dongle) = dongle {
                let version = dongle.firmware_identity.known().map_or_else(
                    || {
                        let [major, minor, patch] = dongle.firmware_version;
                        format!("{major}.{minor}.{patch}")
                    },
                    |version| version.to_string(),
                );
                facts.push(("Firmware", fact(version)));
            }
            if let AccessoryRadio::Dongle { id } = radio {
                facts.push(("Serial number", fact(id.clone())));
            }
            if let Some(info) = connection.info {
                let used = info.connected_trackers + info.connected_accessories;
                facts.push((
                    "Connections",
                    fact(match info.capacity {
                        Some(capacity) => format!("{used} of {capacity}"),
                        None => used.to_string(),
                    }),
                ));
            }
            let mut rows = Vec::new();
            if let (Some(dongle), AccessoryRadio::Dongle { id }) = (dongle, radio) {
                rows.push(this.paired_tracker(dongle, id, p, cx));
            }
            if let Some(info) = connection
                .info
                .filter(|info| info.available && info.accessory_supported)
            {
                let connected = info.connected_accessories;
                let mut note = info.accessory_capacity.map_or_else(
                    || format!("{connected} connected"),
                    |capacity| format!("{connected} of {capacity} connected"),
                );
                if info.is_default {
                    note.push_str(". New accessories use this connection.");
                }
                let add = button(
                    "pair-accessory",
                    "Pair an accessory",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.open_pairing(None, cx)));
                rows.push(ui::row(p, "Accessories", Some(note.into()), add).into_any_element());
            }
            rows.extend(this.forget_row(radio, dongle, p, cx));
            let notices = problems
                .into_iter()
                .map(|problem| ui::alert(AlertKind::Warning, p, problem).into_any_element())
                .chain(update)
                .collect();
            let sheet = Sheet {
                facts,
                notices,
                rows,
                ..Sheet::default()
            };
            Some((name, sheet))
        })
        .pop()
    }

    /// The tracker paired with a dongle, and whether it is connected.
    fn paired_tracker(
        &self,
        dongle: &DongleInfo,
        id: &str,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let hub = self.hub.read(cx);
        let trackers: Vec<String> = dongle
            .bonded_trackers
            .iter()
            .map(|tracker| {
                let name = bonded_tracker_name(tracker, &hub.devices)
                    .unwrap_or_else(|| format_address(tracker.address));
                if dongle.connected_devices.contains(&tracker.address) {
                    format!("{name}, connected")
                } else {
                    format!("{name}, not connected")
                }
            })
            .collect();
        let (note, label) = if trackers.is_empty() {
            ("None paired".to_owned(), "Pair a tracker")
        } else {
            (trackers.join(" · "), "Pair another")
        };
        let id = id.to_owned();
        let pair = button("pair-with-dongle", label, ButtonKind::Secondary, p)
            .small()
            .on_click(cx.listener(move |this, _, _, cx| this.open_pairing(Some(id.clone()), cx)));
        ui::row(p, "Tracker", Some(note.into()), pair).into_any_element()
    }

    /// Lets a dongle forget its tracker.
    fn forget_row(
        &self,
        radio: &AccessoryRadio,
        dongle: Option<&DongleInfo>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let AccessoryRadio::Dongle { id } = radio else {
            return None;
        };
        let forget = self.forget.get(id)?;
        let (button, status) = forget.update(cx, |forget, cx| {
            (forget.button(p, cx), forget.status().to_owned())
        });
        let paired = dongle.is_some_and(|dongle| !dongle.bonded_trackers.is_empty());
        (paired || !status.is_empty()).then(|| {
            let note = (!status.is_empty()).then(|| status.into());
            let button = if paired { button } else { div() };
            ui::row(p, "Pairing", note, button).into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_client::client::BondedTracker;

    use super::*;

    fn radio(radio: AccessoryRadio) -> AccessoryRadioInfo {
        AccessoryRadioInfo {
            name: String::new(),
            radio,
            is_default: false,
            available: true,
            accessory_supported: true,
            connected_accessories: 0,
            connecting_accessories: 0,
            connected_trackers: 0,
            capacity: None,
            accessory_capacity: None,
            connections: Vec::new(),
            nearby: Vec::new(),
            error: None,
        }
    }

    fn dongle(id: &str) -> DongleInfo {
        DongleInfo {
            id: id.into(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
            connected_devices: Vec::new(),
            bonded_trackers: Vec::new(),
            state: odyssey_hub_client::client::DongleState::default(),
        }
    }

    #[test]
    fn a_dongles_line_says_whether_its_tracker_is_connected() {
        let mut dongle = dongle("A");
        assert_eq!(tracker_summary(&dongle), "No tracker paired");
        dongle.bonded_trackers = vec![BondedTracker {
            address: [1; 6],
            name: String::new(),
        }];
        assert_eq!(tracker_summary(&dongle), "Tracker not connected");
        dongle.connected_devices = vec![[1; 6]];
        assert_eq!(tracker_summary(&dongle), "Tracker connected");
    }

    #[test]
    fn each_dongle_is_listed_once_before_the_computers_radios() {
        let radios = [
            radio(AccessoryRadio::Native {
                id: "AA:BB:CC:DD:EE:FF".into(),
            }),
            radio(AccessoryRadio::Dongle { id: "B".into() }),
        ];
        let dongles = [dongle("C"), dongle("B")];
        // The updater reads ids from USB, where the case can differ, and it alone sees a dongle
        // that is in update mode.
        let updating = ["b".to_owned(), "D".to_owned()];
        let list = connections(&radios, &dongles, &updating);
        let order: Vec<_> = list.iter().map(|c| radio_value(&c.radio)).collect();
        assert_eq!(
            order,
            [
                "dongle:B",
                "dongle:C",
                "dongle:D",
                "native:AA:BB:CC:DD:EE:FF"
            ]
        );
        assert!(list[0].info.is_some() && list[0].dongle.is_some());
        assert!(list[1].info.is_none() && list[1].dongle.is_some());
        assert!(list[2].info.is_none() && list[2].dongle.is_none());
    }
}
