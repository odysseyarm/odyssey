//! Every way this computer reaches trackers and accessories: each Odyssey dongle and its own
//! Bluetooth, with everything about it in one place: what it carries, its firmware, and the
//! buttons to pair and forget.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div, px,
};
use odyssey_hub_client::client::DongleInfo;
use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryRadioInfo};

use super::{DevicesEvent, DevicesView, MONO_FONT};
use crate::components::firmware_update::dongle_updates;
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::theme::{Palette, RADIUS};
use crate::views::accessories::radios::{connection_name, radio_error_summary, radio_value};
use crate::views::device_label::format_address;
use crate::views::{device_label_in, dongle_message};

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
        let mut rows = Vec::new();
        for connection in list {
            let update = match &connection.radio {
                AccessoryRadio::Dongle { id } => updates
                    .iter_mut()
                    .find(|(updated, _)| updated.eq_ignore_ascii_case(id))
                    .and_then(|(_, content)| content.take()),
                _ => None,
            };
            rows.push(self.connection(&connection, update, p, cx));
        }
        panel.children(rows).into_any_element()
    }

    /// The trackers paired with a dongle, and whether each is connected.
    fn paired_trackers(&self, dongle: &DongleInfo, p: &Palette, cx: &Context<'_, Self>) -> Div {
        let hub = self.hub.read(cx);
        let mut list = div().flex().flex_col().gap_1();
        for address in &dongle.bonded_devices {
            let connected = dongle.connected_devices.contains(address);
            let label = hub
                .devices
                .iter()
                .find(|device| {
                    device.uuid == *address
                        || odyssey_protocol::control::ble_address(device.uuid) == *address
                })
                .map_or_else(
                    || format_address(*address),
                    |device| device_label_in(device, &hub.devices),
                );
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

    fn connection(
        &self,
        connection: &Connection<'_>,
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
            .flex()
            .flex_col()
            .gap_2()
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
                            .child(connection_name(&connection.radio)),
                    )
                    .child(details_button),
            );
        let muted = |text: String| div().text_sm().text_color(p.fg_muted).child(text);
        let warning = |text: String| div().text_sm().text_color(p.warning_ink).child(text);

        if let Some(dongle) = connection.dongle {
            if let Some(message) = dongle_message(dongle.state) {
                // The update says the same thing.
                if update.is_none() {
                    row = row.child(warning(message.into()));
                }
            } else {
                row = row
                    .child(muted(
                        if let Some(version) = dongle.firmware_identity.known() {
                            format!("Firmware {version}")
                        } else {
                            let [major, minor, patch] = dongle.firmware_version;
                            format!("Firmware {major}.{minor}.{patch}")
                        },
                    ))
                    .child(if dongle.bonded_devices.is_empty() {
                        muted("No trackers paired".into())
                    } else {
                        self.paired_trackers(dongle, p, cx)
                    });
            }
        }
        match connection.info {
            Some(info) => {
                if !info.available {
                    row = row.child(warning("Unavailable".into()));
                }
                if info.accessory_supported {
                    let connected = info.connected_accessories;
                    row = row.child(muted(match info.accessory_capacity.filter(|_| is_dongle) {
                        Some(capacity) => {
                            format!("{connected} of {capacity} accessories connected")
                        }
                        None => format!("{connected} accessories connected"),
                    }));
                } else if is_dongle && info.available {
                    row = row.child(warning(
                        "To pair accessories with this dongle, update its firmware first.".into(),
                    ));
                }
                if let Some(error) = &info.error {
                    row = row.child(warning(
                        radio_error_summary(&connection.radio, error).into_owned(),
                    ));
                }
            }
            None if is_dongle
                && connection
                    .dongle
                    .is_some_and(|dongle| dongle_message(dongle.state).is_none()) =>
            {
                row = row.child(muted("Starting…".into()));
            }
            None => {}
        }
        row = row.children(update);

        let mut actions = div().flex().flex_wrap().gap_2();
        if is_dongle
            && connection
                .dongle
                .is_some_and(|dongle| dongle_message(dongle.state).is_none())
        {
            actions = actions.child(
                button(
                    (ElementId::from(stable_id.clone()), "pair-tracker"),
                    "Pair a tracker",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .disabled(self.pairing)
                .on_click(cx.listener(|this, _, _, cx| this.open_pairing(cx))),
            );
        }
        if connection
            .info
            .is_some_and(|info| info.available && info.accessory_supported)
        {
            actions = actions.child(
                button(
                    (ElementId::from(stable_id.clone()), "pair-accessory"),
                    "Pair an accessory",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::Accessories))),
            );
        }
        row = row.child(actions);

        if expanded {
            let mut details = div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_3()
                .border_t_1()
                .border_color(p.line)
                .child(
                    div()
                        .id((ElementId::from(stable_id.clone()), "connection-stable-id"))
                        .overflow_x_scroll()
                        .text_xs()
                        .font_family(MONO_FONT)
                        .text_color(p.fg_muted)
                        .child(stable_id),
                );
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
            let pairing = match &connection.radio {
                AccessoryRadio::Dongle { id } => self.dongle_pairing.get(id).filter(|_| {
                    connection.dongle.is_some_and(|dongle| {
                        dongle_message(dongle.state).is_none() && !dongle.bonded_devices.is_empty()
                    })
                }),
                _ => None,
            };
            if let Some(pairing) = pairing {
                let (forget_all, status) = pairing.update(cx, |pairing, cx| {
                    (pairing.forget_all(p, cx), pairing.status().to_owned())
                });
                details = details.child(forget_all);
                // The pairing steps show it while they are open.
                if !self.pairing && !status.is_empty() {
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
            bonded_devices: Vec::new(),
            state: odyssey_hub_client::client::DongleState::default(),
        }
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
