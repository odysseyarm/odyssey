//! Every way this computer reaches trackers and accessories: its own Bluetooth and each
//! Odyssey dongle, with what each one carries.

use std::collections::BTreeSet;

use gpui::{
    AnyElement, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, div, px,
};
use odyssey_hub_client::client::DongleInfo;
use odyssey_hub_common::accessory::{AccessoryRadio, AccessoryRadioInfo};

use super::{HomeEvent, HomeView};
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::theme::Palette;
use crate::views::accessories::radios::{connection_name, radio_error_summary, radio_value};
use crate::views::dongle_message;

/// The font of ids and addresses.
const MONO_FONT: &str = if cfg!(windows) {
    "Consolas"
} else {
    "monospace"
};

/// One row of the section: a Bluetooth radio, a dongle, or a dongle the hub
/// lists as a radio.
struct Connection<'a> {
    radio: AccessoryRadio,
    info: Option<&'a AccessoryRadioInfo>,
    dongle: Option<&'a DongleInfo>,
}

/// The computer's radios first, then dongles by id. A dongle the hub cannot use
/// yet is listed from its dongle record alone.
fn connections<'a>(
    radios: &'a [AccessoryRadioInfo],
    dongles: &'a [DongleInfo],
) -> Vec<Connection<'a>> {
    let mut list: Vec<_> = radios
        .iter()
        .filter(|info| !matches!(info.radio, AccessoryRadio::Dongle { .. }))
        .map(|info| Connection {
            radio: info.radio.clone(),
            info: Some(info),
            dongle: None,
        })
        .collect();
    let ids: BTreeSet<&str> = dongles
        .iter()
        .map(|dongle| dongle.id.as_str())
        .chain(radios.iter().filter_map(|info| match &info.radio {
            AccessoryRadio::Dongle { id } => Some(id.as_str()),
            _ => None,
        }))
        .collect();
    list.extend(ids.into_iter().map(|id| Connection {
        radio: AccessoryRadio::Dongle { id: id.into() },
        info: radios.iter().find(
            |info| matches!(&info.radio, AccessoryRadio::Dongle { id: radio } if radio == id),
        ),
        dongle: dongles.iter().find(|dongle| dongle.id == id),
    }));
    list
}

fn plural(count: usize, one: &str) -> String {
    if count == 1 {
        format!("1 {one}")
    } else {
        format!("{count} {one}s")
    }
}

impl HomeView {
    pub(super) fn connections(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        let (radios, dongles) = {
            let hub = self.hub.read(cx);
            (hub.accessory_radios.clone(), hub.dongles.clone())
        };
        let list = connections(&radios, &dongles);
        let mut panel = card(p).child(card_title(p, "Connections"));
        if list.is_empty() {
            return panel
                .child(div().mt_3().text_sm().text_color(p.fg_muted).child(
                    "No connections. Turn on this computer's Bluetooth or plug in an Odyssey dongle.",
                ))
                .into_any_element();
        }
        let mut cards = div().mt_3().flex().flex_wrap().items_start().gap_3();
        for connection in list {
            cards = cards.child(self.connection_card(&connection, p, cx));
        }
        panel = panel.child(cards);
        panel.into_any_element()
    }

    fn connection_card(
        &self,
        connection: &Connection<'_>,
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
        let mut row = card(p).w(px(300.0)).min_w_0().max_w_full().child(
            div()
                .flex()
                .items_start()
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
        let muted = |text: String| div().mt_1().text_sm().text_color(p.fg_muted).child(text);
        let warning = |text: String| div().mt_1().text_sm().text_color(p.warning_ink).child(text);

        if let Some(dongle) = connection.dongle {
            if let Some(message) = dongle_message(dongle.state) {
                row = row.child(warning(message.into()));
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
                    .child(muted(format!(
                        "{} paired · {} connected",
                        plural(dongle.bonded_devices.len(), "tracker"),
                        dongle.connected_devices.len(),
                    )));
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
                        "Update this dongle's firmware before pairing accessories with it.".into(),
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

        let mut actions = div().mt_2().flex().flex_wrap().gap_2();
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
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::OpenPairing))),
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
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::OpenAccessories))),
            );
        }
        row = row.child(actions);

        if expanded {
            let mut details = div().mt_3().pt_3().border_t_1().border_color(p.line).child(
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
                        div().mt_2().text_xs().text_color(p.fg_muted).child(error.clone())
                    }));
                if info.is_default {
                    details = details.child(muted(
                        "Accessories use this connection unless you choose another.".into(),
                    ));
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
    fn each_dongle_is_listed_once_after_the_computers_radios() {
        let radios = [
            radio(AccessoryRadio::Dongle { id: "B".into() }),
            radio(AccessoryRadio::Native {
                id: "AA:BB:CC:DD:EE:FF".into(),
            }),
        ];
        let dongles = [dongle("C"), dongle("B")];
        let list = connections(&radios, &dongles);
        let order: Vec<_> = list.iter().map(|c| radio_value(&c.radio)).collect();
        assert_eq!(order, ["native:AA:BB:CC:DD:EE:FF", "dongle:B", "dongle:C"]);
        assert!(list[1].info.is_some() && list[1].dongle.is_some());
        assert!(list[2].info.is_none() && list[2].dongle.is_some());
    }
}
