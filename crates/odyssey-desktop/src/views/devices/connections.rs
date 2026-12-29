//! Every way this computer reaches trackers and accessories: each Odyssey dongle and its own
//! Bluetooth, with everything about it in one place: what it carries, its firmware, and the
//! buttons to pair and forget.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, IntoElement as _, ParentElement as _,
    Styled as _, div, px,
};
use odyssey_hub_client::client::DongleInfo;
use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryRadioInfo};

use super::{DevicesEvent, DevicesView};
use crate::components::firmware_update::dongle_updates;
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::theme::{Palette, RADIUS};
use crate::views::accessories::radios::{connection_name, radio_error_summary, radio_value};
use crate::views::device_label::{bonded_tracker_name, format_address};
use crate::views::dongle_message;

/// One row of the section: a Bluetooth radio, a dongle, or a dongle the hub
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

impl DevicesView {
    pub(super) fn connections(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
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
        let panel = card(p)
            .gap_3()
            .child(card_title(p, "Dongles and Bluetooth"));
        if list.is_empty() {
            return panel
                .child(div().text_sm().text_color(p.fg_muted).child(
                    "No connections. Turn on this computer's Bluetooth or plug in an Odyssey dongle.",
                ))
                .into_any_element();
        }
        let ids: Vec<String> = list
            .iter()
            .filter_map(|connection| match &connection.radio {
                AccessoryRadio::Dongle { id } => Some(id.clone()),
                _ => None,
            })
            .collect();
        let mut rows = Vec::new();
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
            rows.push(self.connection(&connection, name, update, p, cx));
        }
        // Side by side where they fit, so several dongles take little height.
        panel
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .children(rows),
            )
            .into_any_element()
    }

    /// The tracker paired with a dongle, and whether it is connected.
    fn paired_tracker(&self, dongle: &DongleInfo, p: &Palette, cx: &Context<'_, Self>) -> Div {
        let hub = self.hub.read(cx);
        let mut list = div().flex().flex_col().gap_1();
        for tracker in &dongle.bonded_trackers {
            let connected = dongle.connected_devices.contains(&tracker.address);
            let label = bonded_tracker_name(tracker, &hub.devices)
                .unwrap_or_else(|| format_address(tracker.address));
            list = list.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    // A paired tracker that is turned off is normal, not an error, so its dot is
                    // neutral.
                    .child(div().size_2().rounded_full().bg(if connected {
                        p.success
                    } else {
                        p.fg_faint
                    }))
                    .child(div().text_color(p.fg).child(label))
                    .child(div().text_color(p.fg_muted).child(if connected {
                        "Connected"
                    } else {
                        "Not connected"
                    })),
            );
        }
        list
    }

    /// The buttons that pair something with this connection.
    fn pair_buttons(
        &self,
        connection: &Connection<'_>,
        stable_id: &str,
        pairs_trackers: bool,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Div {
        let id = |name: &'static str| (ElementId::from(stable_id.to_owned()), name);
        let mut buttons = div().flex().flex_wrap().gap_2();
        if let (true, AccessoryRadio::Dongle { id: dongle }) = (pairs_trackers, &connection.radio) {
            let dongle = dongle.clone();
            buttons = buttons.child(
                button(
                    id("pair-tracker"),
                    "Pair a tracker",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .disabled(self.pairing_card(cx).is_some())
                .on_click(
                    cx.listener(move |this, _, _, cx| this.open_pairing(Some(dongle.clone()), cx)),
                ),
            );
        }
        if connection
            .info
            .is_some_and(|info| info.available && info.accessory_supported)
        {
            buttons = buttons.child(
                button(
                    id("pair-accessory"),
                    "Pair an accessory",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::Accessories))),
            );
        }
        buttons
    }

    fn connection(
        &self,
        connection: &Connection<'_>,
        name: String,
        update: Option<AnyElement>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let is_dongle = matches!(connection.radio, AccessoryRadio::Dongle { .. });
        let stable_id = radio_value(&connection.radio);
        let expanded = self.expanded_connections.contains(&connection.radio);
        let radio = connection.radio.clone();
        let details_button = button(
            (ElementId::from(stable_id.clone()), "connection-details"),
            if expanded { "Hide details" } else { "Details" },
            ButtonKind::Ghost,
            p,
        )
        .small()
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.expanded_connections.remove(&radio) {
                this.expanded_connections.insert(radio.clone());
            }
            cx.notify();
        }));
        let mut row = div()
            .flex_basis(px(320.))
            .flex_grow(1.0)
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .p_3()
            .rounded(px(RADIUS))
            .bg(p.surface_alt)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg_strong)
                            .child(name),
                    )
                    .child(details_button),
            );
        let muted = |text: String| div().text_sm().text_color(p.fg_muted).child(text);

        // One line says what it carries. The tracker, the pairing buttons and the rest are in its
        // details, and anything to act on shows below the line.
        let mut facts: Vec<String> = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        let working = connection
            .dongle
            .filter(|dongle| dongle_message(dongle.state).is_none());
        if let Some(message) = connection
            .dongle
            .and_then(|dongle| dongle_message(dongle.state))
            // The update says the same thing.
            .filter(|_| update.is_none())
        {
            problems.push(message.into());
        }
        if let Some(dongle) = working {
            facts.push(tracker_summary(dongle).into());
        }
        match connection.info {
            Some(info) => {
                if !info.available {
                    problems.push("Unavailable".into());
                }
                if info.accessory_supported {
                    let connected = info.connected_accessories;
                    facts.push(match info.accessory_capacity.filter(|_| is_dongle) {
                        Some(capacity) => format!("{connected} of {capacity} accessories"),
                        None => format!("{connected} accessories connected"),
                    });
                } else if is_dongle && info.available {
                    problems.push(
                        "To pair accessories with this dongle, update its firmware first.".into(),
                    );
                }
                if let Some(error) = &info.error {
                    problems.push(radio_error_summary(&connection.radio, error).into_owned());
                }
            }
            None if working.is_some() => facts.push("Starting…".into()),
            None => {}
        }
        row = row
            .children((!facts.is_empty()).then(|| muted(facts.join(" · "))))
            .children(
                problems
                    .into_iter()
                    .map(|text| div().text_sm().text_color(p.warning_ink).child(text)),
            )
            .children(update);

        if expanded {
            let mut details = div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(p.line)
                .children(
                    working
                        .filter(|dongle| !dongle.bonded_trackers.is_empty())
                        .map(|dongle| self.paired_tracker(dongle, p, cx)),
                )
                .child(self.pair_buttons(connection, &stable_id, working.is_some(), p, cx))
                .children(working.map(|dongle| {
                    muted(if let Some(version) = dongle.firmware_identity.known() {
                        format!("Firmware {version}")
                    } else {
                        let [major, minor, patch] = dongle.firmware_version;
                        format!("Firmware {major}.{minor}.{patch}")
                    })
                }))
                .children(match &connection.radio {
                    AccessoryRadio::Dongle { id } => Some(muted(format!("Serial number {id}"))),
                    _ => None,
                });
            if let Some(info) = connection.info {
                details = details
                    .child(muted(format!(
                        "{} trackers and {} accessories connected. {} accessories connecting.",
                        info.connected_trackers,
                        info.connected_accessories,
                        info.connecting_accessories,
                    )))
                    .child(muted(if is_dongle {
                        format!(
                            "Total connection limit: {}. Accessory limit: {}.",
                            info.capacity
                                .map_or_else(|| "unknown".into(), |capacity| capacity.to_string()),
                            info.accessory_capacity
                                .map_or_else(|| "unknown".into(), |capacity| capacity.to_string()),
                        )
                    } else {
                        "This computer's Bluetooth limit depends on its hardware and what other apps are using.".into()
                    }))
                    .children(info.error.as_ref().map(|error| {
                        div().text_xs().text_color(p.fg_muted).child(error.clone())
                    }));
                if info.is_default {
                    details = details.child(muted(
                        "Accessories use this connection unless you choose another.".into(),
                    ));
                }
            }
            let forget = match &connection.radio {
                AccessoryRadio::Dongle { id } => self
                    .forget
                    .get(id)
                    .filter(|_| working.is_some_and(|dongle| !dongle.bonded_trackers.is_empty())),
                _ => None,
            };
            if let Some(forget) = forget {
                let (button, status) = forget.update(cx, |forget, cx| {
                    (forget.button(p, cx), forget.status().to_owned())
                });
                details = details.child(button);
                if !status.is_empty() {
                    details = details.child(muted(status));
                }
            }
            row = row.child(details);
        }
        row.into_any_element()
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
