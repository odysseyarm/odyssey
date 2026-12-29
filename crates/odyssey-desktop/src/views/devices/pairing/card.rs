//! Pairing a tracker with a dongle. Both are plugged into this computer, which gives them a key for
//! each other, so it is one button and done at once.

use gpui::{
    Context, Div, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, TestSupportExt as _, Window, div, px,
};
use odyssey_hub_client::client::{DongleInfo, DonglePairing, DongleState};
use odyssey_hub_common::device::{Device, DeviceGate, Transport};
use odyssey_protocol::control::ble_address;

use super::{NOT_CONNECTED, on_runtime};
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card, card_title};
use crate::hub::Hub;
use crate::theme::{Palette, palette};
use crate::views::device_label::{can_pair, device_name_in, format_address};
use crate::views::{dongle_message, gate_message};

/// One side of a pairing: what is plugged in, and which one it is about.
#[derive(Debug, PartialEq, Eq)]
enum Side<K> {
    /// Nothing that can be paired is plugged in, and what to do about it.
    Missing(&'static str),
    Only(K, String),
    /// Several are plugged in, each with its name.
    Several(Option<K>, Vec<(K, String)>),
}

impl<K: PartialEq + Clone> Side<K> {
    /// `ready` can be paired. `missing` is what to do when nothing can.
    fn of(mut ready: Vec<(K, String)>, missing: &'static str, picked: Option<&K>) -> Self {
        ready.sort_by(|(_, a), (_, b)| a.cmp(b));
        match ready.len() {
            0 => Self::Missing(missing),
            1 => {
                let (key, name) = ready.remove(0);
                Self::Only(key, name)
            }
            _ => {
                let picked = picked.filter(|picked| ready.iter().any(|(key, _)| key == *picked));
                Self::Several(picked.cloned(), ready)
            }
        }
    }

    const fn chosen(&self) -> Option<&K> {
        match self {
            Self::Missing(_) => None,
            Self::Only(key, _) => Some(key),
            Self::Several(picked, _) => picked.as_ref(),
        }
    }
}

const BONDS_FULL: &str = "This tracker can't pair with any more computers or dongles. In its Advanced settings, select Forget pairing next to one you no longer use.";

/// A tracker that is off only charges when it is plugged in.
const PLUG_IN_TRACKER: &str = "Plug it into this computer and turn it on.";

/// Trackers on a USB cable. One on Bluetooth alone can't be given a key.
fn trackers(devices: &[Device], picked: Option<&[u8; 6]>) -> Side<[u8; 6]> {
    let plugged = || {
        devices
            .iter()
            .filter(|device| can_pair(device) && device.transport == Transport::Usb)
    };
    let served = |device: &&Device| {
        device.control && matches!(device.gate, DeviceGate::None | DeviceGate::SchemaMismatch)
    };
    Side::of(
        plugged()
            .filter(served)
            .map(|device| (device.uuid, device_name_in(device, devices)))
            .collect(),
        plugged()
            .find_map(|device| gate_message(device.gate))
            .unwrap_or(PLUG_IN_TRACKER),
        picked,
    )
}

fn dongles(dongles: &[DongleInfo], picked: Option<&String>) -> Side<String> {
    Side::of(
        dongles
            .iter()
            .filter(|dongle| dongle.state == DongleState::Ready)
            .map(|dongle| (dongle.id.clone(), dongle.id.clone()))
            .collect(),
        dongles
            .iter()
            .find_map(|dongle| dongle_message(dongle.state))
            .unwrap_or("Plug it into this computer."),
        picked,
    )
}

/// A tracker and a dongle that were just paired.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Done {
    tracker: [u8; 6],
    /// As it was called when it was paired, because it leaves the list when it is unplugged.
    name: String,
    dongle: String,
    connected_elsewhere: bool,
}

impl Done {
    fn message(&self, devices: &[Device], dongles: &[DongleInfo]) -> String {
        let name = &self.name;
        let connected = dongles.iter().any(|dongle| {
            dongle.id == self.dongle
                && dongle
                    .connected_devices
                    .contains(&ble_address(self.tracker))
        });
        let plugged = devices
            .iter()
            .any(|device| device.uuid == self.tracker && device.transport == Transport::Usb);
        if connected && plugged {
            format!("{name} is paired and connected. You can unplug it.")
        } else if connected {
            format!("{name} is paired and connected.")
        } else if self.connected_elsewhere {
            format!(
                "{name} is paired. It's still connected to another computer or dongle. To use it here, unplug that dongle or turn off that computer's Bluetooth."
            )
        } else {
            format!("{name} is paired. Connecting…")
        }
    }
}

enum Progress {
    Ready,
    Pairing,
    Done(Done),
    Failed(String),
}

pub(in crate::views::devices) enum PairingEvent {
    /// The tracker has another pairing now.
    Paired([u8; 6]),
    Closed,
}

impl EventEmitter<PairingEvent> for PairingCard {}

pub(in crate::views::devices) struct PairingCard {
    hub: Entity<Hub>,
    tracker: Option<[u8; 6]>,
    dongle: Option<String>,
    progress: Progress,
    _subscription: Subscription,
}

impl PairingCard {
    /// `dongle` is the one somebody asked to pair.
    pub(in crate::views::devices) fn new(
        hub: Entity<Hub>,
        dongle: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let subscription = cx.observe(&hub, |_, _, cx| cx.notify());
        Self {
            hub,
            tracker: None,
            dongle,
            progress: Progress::Ready,
            _subscription: subscription,
        }
    }

    fn pair(&mut self, tracker: [u8; 6], dongle: String, cx: &mut Context<'_, Self>) {
        cx.notify();
        let hub = self.hub.read(cx);
        let Some(device) = hub.devices.iter().find(|device| device.uuid == tracker) else {
            return;
        };
        let Some(client) = hub.client() else {
            self.progress = Progress::Failed(NOT_CONNECTED.into());
            return;
        };
        let name = device_name_in(device, &hub.devices);
        let device = device.clone();
        self.progress = Progress::Pairing;
        cx.spawn(async move |this, cx| {
            let id = dongle.clone();
            let outcome =
                on_runtime(async move { client.device(device).pair_with_dongle(id).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.progress = match outcome {
                    Ok(DonglePairing::BondsFull) => Progress::Failed(BONDS_FULL.into()),
                    Ok(pairing) => {
                        cx.emit(PairingEvent::Paired(tracker));
                        Progress::Done(Done {
                            tracker,
                            name,
                            dongle,
                            connected_elsewhere: pairing == DonglePairing::ConnectedElsewhere,
                        })
                    }
                    Err(error) => {
                        tracing::error!("Failed to pair a tracker with a dongle: {error}");
                        Progress::Failed(format!(
                            "Couldn't pair. Unplug the tracker and the dongle, plug them back in, then try again. ({error})"
                        ))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn close_button(
        id: &'static str,
        label: &'static str,
        kind: ButtonKind,
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        button(id, label, kind, p).on_click(cx.listener(|_, _, _, cx| {
            cx.emit(PairingEvent::Closed);
        }))
    }

    /// What pairing these two changes, if it changes something that worked.
    fn consequence(
        &self,
        tracker: [u8; 6],
        dongle: &str,
        cx: &Context<'_, Self>,
    ) -> Option<String> {
        let hub = self.hub.read(cx);
        let bonded = &hub
            .dongles
            .iter()
            .find(|listed| listed.id == dongle)?
            .bonded_devices;
        let last = *bonded.first()?;
        if last == ble_address(tracker) {
            return Some(
                "These two are already paired. Pair them again if they don't connect.".into(),
            );
        }
        let last = hub
            .devices
            .iter()
            .find(|device| ble_address(device.uuid) == last)
            .map_or_else(
                || format_address(last),
                |device| device_name_in(device, &hub.devices),
            );
        Some(format!(
            "A dongle works with one tracker, so this one forgets {last}."
        ))
    }
}

/// A line of the card: what it is about, and the one thing that is plugged in or all to choose from.
fn line<K: PartialEq + Clone + 'static>(
    what: &'static str,
    side: Side<K>,
    enabled: bool,
    pick: impl Fn(&mut PairingCard, K) + Copy + 'static,
    p: &Palette,
    cx: &Context<'_, PairingCard>,
) -> Div {
    let value = div().flex_1().min_w_0().text_sm();
    let value = match side {
        Side::Missing(what) => value.text_color(p.fg_muted).child(what),
        Side::Only(_, name) => value.text_color(p.fg).child(name),
        Side::Several(picked, all) => {
            value
                .flex()
                .flex_wrap()
                .gap_1()
                .children(all.into_iter().enumerate().map(|(index, (key, name))| {
                    let kind = if picked.as_ref() == Some(&key) {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Secondary
                    };
                    let id = SharedString::from(format!("pair-{}-{index}", what.to_lowercase()));
                    button(id, name, kind, p)
                        .small()
                        .disabled(!enabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            pick(this, key.clone());
                            this.progress = Progress::Ready;
                            cx.notify();
                        }))
                }))
        }
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(64.0))
                .flex_shrink_0()
                .text_sm()
                .text_color(p.fg_muted)
                .child(what),
        )
        .child(value)
}

impl Render for PairingCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &palette(cx);
        let body = card(p)
            .id("pairing")
            .test_support()
            .gap_3()
            .child(card_title(p, "Pair a tracker with a dongle"));
        let actions = div().flex().flex_wrap().items_center().gap_2();
        if let Progress::Done(done) = &self.progress {
            let hub = self.hub.read(cx);
            let message = done.message(&hub.devices, &hub.dongles);
            return body.child(alert(AlertKind::Success, p, message)).child(
                actions
                    .child(Self::close_button(
                        "pairing-close",
                        "Done",
                        ButtonKind::Primary,
                        p,
                        cx,
                    ))
                    .child(
                        button("pair-another", "Pair another", ButtonKind::Secondary, p).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.progress = Progress::Ready;
                                cx.notify();
                            }),
                        ),
                    ),
            );
        }
        let hub = self.hub.read(cx);
        let tracker = trackers(&hub.devices, self.tracker.as_ref());
        let dongle = dongles(&hub.dongles, self.dongle.as_ref());
        let chosen = tracker.chosen().copied().zip(dongle.chosen().cloned());
        let pairing = matches!(self.progress, Progress::Pairing);
        let consequence = chosen
            .as_ref()
            .filter(|_| !pairing)
            .and_then(|(tracker, dongle)| self.consequence(*tracker, dongle, cx));
        let failure = match &self.progress {
            Progress::Failed(error) => Some(alert(AlertKind::Danger, p, error.clone())),
            _ => None,
        };
        let label = if pairing { "Pairing…" } else { "Pair" };
        let pair = button("pair", label, ButtonKind::Primary, p)
            .disabled(pairing || chosen.is_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some((tracker, dongle)) = chosen.clone() {
                    this.pair(tracker, dongle, cx);
                }
            }));
        let muted = |text: SharedString| div().text_sm().text_color(p.fg_muted).child(text);
        body.child(line(
            "Tracker",
            tracker,
            !pairing,
            |this, tracker| this.tracker = Some(tracker),
            p,
            cx,
        ))
        .child(line(
            "Dongle",
            dongle,
            !pairing,
            |this, dongle| this.dongle = Some(dongle),
            p,
            cx,
        ))
        .children(consequence.map(|text| muted(text.into())))
        .children(failure)
        .child(
            actions
                .child(pair)
                .child(Self::close_button("pairing-close", "Cancel", ButtonKind::Secondary, p, cx)),
        )
        .child(
            muted("No dongle? To use this computer's Bluetooth instead, open the tracker's settings and select Pair with this computer.".into())
                .text_xs(),
        )
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{DeviceAvailability, DfuMode, EventsTransport};
    use odyssey_hub_common::firmware_version::FirmwareVersion;
    use odyssey_protocol::ProductId;

    use super::*;

    fn tracker(last: u8, name: &str) -> Device {
        Device {
            uuid: [1, 2, 3, 4, 5, last],
            transport: Transport::Usb,
            control: true,
            dfu: DfuMode::None,
            auto_transport: true,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: EventsTransport::Wired,
            events_connected: true,
            product_id: ProductId::AtsLite as u16,
            name: Device::name_bytes(name),
            netcore_known: false,
            netcore_version: FirmwareVersion::default(),
            bootloader_version: FirmwareVersion::default(),
            availability: DeviceAvailability::default(),
            gate: DeviceGate::None,
        }
    }

    fn dongle(id: &str) -> DongleInfo {
        DongleInfo {
            id: id.into(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: FirmwareVersion::default(),
            connected_devices: Vec::new(),
            bonded_devices: Vec::new(),
            state: DongleState::Ready,
        }
    }

    #[test]
    fn the_only_tracker_on_a_cable_needs_no_choosing() {
        let on_bluetooth = Device {
            transport: Transport::UsbMux,
            ..tracker(1, "Rifle")
        };
        assert_eq!(
            trackers(std::slice::from_ref(&on_bluetooth), None),
            Side::Missing(PLUG_IN_TRACKER)
        );
        let plugged = tracker(2, "Pistol");
        assert_eq!(
            trackers(&[on_bluetooth, plugged.clone()], None),
            Side::Only(plugged.uuid, "Pistol".into())
        );
    }

    #[test]
    fn a_tracker_that_is_plugged_in_but_not_usable_says_why() {
        for (gate, control) in [
            (DeviceGate::UpdateRequired, false),
            (DeviceGate::NoUsbPermission, false),
            (DeviceGate::UsbInUse, false),
        ] {
            let device = Device {
                gate,
                control,
                ..tracker(1, "Rifle")
            };
            assert_eq!(
                trackers(&[device], None),
                Side::Missing(gate_message(gate).unwrap())
            );
        }
    }

    #[test]
    fn one_of_several_is_chosen_until_it_leaves() {
        let both = [dongle("a"), dongle("b")];
        let picked = "b".to_owned();
        assert_eq!(dongles(&both, None).chosen(), None);
        assert_eq!(dongles(&both, Some(&picked)).chosen(), Some(&picked));
        // Another one that is left isn't what somebody chose, but there is no other choice.
        assert_eq!(
            dongles(&both[..1], Some(&picked)).chosen(),
            Some(&both[0].id)
        );
        let three = [dongle("a"), dongle("c")];
        assert_eq!(dongles(&three, Some(&picked)).chosen(), None);
    }

    #[test]
    fn the_result_follows_the_dongle() {
        let done = Done {
            tracker: tracker(1, "").uuid,
            name: "Rifle".into(),
            dongle: "a".into(),
            connected_elsewhere: false,
        };
        let plugged = [tracker(1, "Rifle")];
        let mut list = [dongle("a"), dongle("b")];
        assert_eq!(
            done.message(&plugged, &list),
            "Rifle is paired. Connecting…"
        );
        list[1].connected_devices = vec![ble_address(done.tracker)];
        assert_eq!(
            done.message(&plugged, &list),
            "Rifle is paired. Connecting…"
        );
        let elsewhere = Done {
            connected_elsewhere: true,
            ..done.clone()
        };
        assert!(
            elsewhere
                .message(&plugged, &list)
                .contains("another computer or dongle")
        );
        list[0].connected_devices = vec![ble_address(done.tracker)];
        for done in [done, elsewhere] {
            assert_eq!(
                done.message(&plugged, &list),
                "Rifle is paired and connected. You can unplug it."
            );
            assert_eq!(done.message(&[], &list), "Rifle is paired and connected.");
        }
    }
}
