//! The radio each accessory connects through (this computer's Bluetooth or a dongle), and the
//! controls that choose it.
//!
//! Which radio owns an accessory does not depend on its screen or tracker assignment.

use super::*;

pub(crate) fn radio_value(radio: &AccessoryRadio) -> String {
    match radio {
        AccessoryRadio::System => "system".into(),
        AccessoryRadio::Native { id } => format!("native:{id}"),
        AccessoryRadio::Dongle { id } => format!("dongle:{id}"),
        AccessoryRadio::Unknown => "unknown".into(),
    }
}

fn parse_radio(value: &str) -> Option<AccessoryRadio> {
    if value == "system" {
        return Some(AccessoryRadio::System);
    }
    let (kind, id) = value.split_once(':')?;
    if id.is_empty() {
        return None;
    }
    match kind {
        "native" => Some(AccessoryRadio::Native { id: id.into() }),
        "dongle" => Some(AccessoryRadio::Dongle { id: id.into() }),
        _ => None,
    }
}

pub(super) fn find_radio<'a>(
    radios: &'a [AccessoryRadioInfo],
    selected: &AccessoryRadio,
) -> Option<&'a AccessoryRadioInfo> {
    radios.iter().find(|info| {
        &info.radio == selected || (*selected == AccessoryRadio::System && info.is_default)
    })
}

/// What a connection is called. `dongle_name` names a dongle by its id.
pub(crate) fn connection_name(
    radio: &AccessoryRadio,
    dongle_name: impl FnOnce(&str) -> String,
) -> String {
    match radio {
        AccessoryRadio::System => "This computer's Bluetooth".into(),
        AccessoryRadio::Native { id } => format!("This computer's Bluetooth ({id})"),
        AccessoryRadio::Dongle { id } => dongle_name(id),
        AccessoryRadio::Unknown => "Unknown radio".into(),
    }
}

fn radio_label(hub: &Hub, radios: &[AccessoryRadioInfo], selected: &AccessoryRadio) -> String {
    let name = |radio| connection_name(radio, |id| hub.dongle_name(id));
    match find_radio(radios, selected) {
        Some(info) => format!(
            "{}{}",
            name(&info.radio),
            if !info.available {
                " (unavailable)"
            } else if !info.accessory_supported {
                " (needs a firmware update)"
            } else {
                ""
            }
        ),
        None => format!("{} (unavailable)", name(selected)),
    }
}

const BLUETOOTH_OFF_SUMMARY: &str = "Odyssey can't use this computer's Bluetooth. Make sure Bluetooth is turned on in your computer's settings.";

/// Platform Bluetooth errors name the OS API, not what the user should do.
pub(crate) fn radio_error_summary<'a>(
    radio: &AccessoryRadio,
    error: &'a str,
) -> std::borrow::Cow<'a, str> {
    const OFF_SIGNATURES: [&str; 6] = [
        "device not ready",
        "winrt",
        "radio is off",
        "0x800710df",
        "no adapter",
        "no bluetooth adapter",
    ];
    let is_dongle = matches!(radio, AccessoryRadio::Dongle { .. });
    let lower = error.to_lowercase();
    if !is_dongle && OFF_SIGNATURES.iter().any(|sig| lower.contains(sig)) {
        return BLUETOOTH_OFF_SUMMARY.into();
    }
    let advice = if is_dongle {
        "Odyssey couldn't use this dongle. Unplug it, then plug it back in."
    } else {
        "Odyssey couldn't use this computer's Bluetooth. Turn Bluetooth off, then turn it back on."
    };
    with_detail(advice, error).into()
}

/// What to do about an accessory that didn't connect, although its radio works.
pub(super) fn connect_error_summary(error: &str) -> String {
    with_detail(
        "Make sure the accessory is turned on and within range. Odyssey keeps trying to connect.",
        error,
    )
}

fn with_detail(advice: &str, error: &str) -> String {
    let first = error.lines().next().unwrap_or_default();
    match first.char_indices().nth(120) {
        Some((end, _)) => format!("{advice} ({}…)", &first[..end]),
        None => format!("{advice} ({first})"),
    }
}

impl AccessoriesView {
    pub(super) fn sync_radio_selects(
        &mut self,
        radios: &[AccessoryRadioInfo],
        nearby: &[NearbyAccessory<'_>],
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let visible = |id: &[u8; 6]| {
            self.infos.contains_key(id) || nearby.iter().any(|entry| entry.accessory.address == *id)
        };
        self.radio_selects.retain(|id, _| visible(id));
        self.radio_drafts.retain(|id, _| visible(id));
        for entry in nearby {
            self.radio_drafts
                .entry(entry.accessory.address)
                .or_insert_with(|| {
                    entry
                        .radios
                        .iter()
                        .find(|radio| radio.is_default)
                        .unwrap_or(&entry.radios[0])
                        .radio
                        .clone()
                });
        }
        for id in self
            .infos
            .keys()
            .copied()
            .chain(nearby.iter().map(|entry| entry.accessory.address))
        {
            let discovered = nearby.iter().find(|entry| entry.accessory.address == id);
            let Some(wanted) = self
                .radio_drafts
                .get(&id)
                .or_else(|| self.infos.get(&id).map(|info| &info.radio))
            else {
                continue;
            };
            // `System` means "whichever radio is default", so it must select that radio's
            // own entry instead of adding a second choice with the same label.
            let wanted_value = find_radio(radios, wanted)
                .map_or_else(|| radio_value(wanted), |info| radio_value(&info.radio));
            let mut choices: Vec<_> = radios
                .iter()
                .filter(|radio| radio.available && radio.accessory_supported)
                .filter(|radio| {
                    discovered.is_none_or(|entry| {
                        entry.radios.iter().any(|seen| seen.radio == radio.radio)
                    })
                })
                .map(|radio| Choice {
                    value: radio_value(&radio.radio),
                    label: radio_label(self.hub.read(cx), radios, &radio.radio).into(),
                })
                .collect();
            if !choices.iter().any(|choice| choice.value == wanted_value) {
                choices.push(Choice {
                    value: wanted_value.clone(),
                    label: {
                        let label = radio_label(self.hub.read(cx), radios, wanted);
                        if discovered.is_some() {
                            format!("{label} (can't see this accessory)").into()
                        } else {
                            label.into()
                        }
                    },
                });
            }
            let selected = choices
                .iter()
                .position(|choice| choice.value == wanted_value)
                .map(IndexPath::new);
            let select = self.radio_selects.entry(id).or_insert_with(|| {
                let state = cx.new(|cx| SelectState::new(choices.clone(), selected, window, cx));
                let confirm = cx.subscribe(
                    &state,
                    move |this, _, event: &SelectEvent<Vec<Choice>>, cx| {
                        let SelectEvent::Confirm(Some(value)) = event else {
                            return;
                        };
                        let Some(radio) = parse_radio(value) else {
                            return;
                        };
                        if this.edit_pending {
                            // The select kept the user's pick, so force a resync to the saved radio.
                            this.forget_shown_assignments();
                            cx.notify();
                            return;
                        }
                        this.radio_drafts.insert(id, radio);
                        cx.notify();
                    },
                );
                AssignSelect {
                    state,
                    shown: Some((choices.clone(), wanted_value.clone())),
                    _confirm: confirm,
                }
            });
            let current = (choices, wanted_value);
            if select.shown.as_ref() != Some(&current) {
                select.state.update(cx, |state, cx| {
                    state.set_items(current.0.clone(), window, cx);
                    state.set_selected_index(selected, window, cx);
                });
                select.shown = Some(current);
            }
        }
    }

    pub(super) fn radio_controls(
        &self,
        id: [u8; 6],
        info: &AccessoryInfo,
        radios: &[AccessoryRadioInfo],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let draft = self.radio_drafts.get(&id).unwrap_or(&info.radio);
        let available = find_radio(radios, draft)
            .is_some_and(|radio| radio.available && radio.accessory_supported);
        let expires = pairing_expiry(radios, draft, id);
        let can_enroll = info.ty != AccessoryType::MarkerControlBoard
            || pairing_window(expires, unix_time_ms()) == PairingWindow::Open;
        let mut controls = div().flex().flex_col().gap_2().child(
            div()
                .text_xs()
                .text_color(p.fg_muted)
                .child("Bluetooth connection"),
        );
        if let Some(select) = self.radio_selects.get(&id) {
            controls = controls.child(
                Select::new(&select.state)
                    .small()
                    .w(px(240.0))
                    .menu_width(px(320.0))
                    .disabled(self.edit_pending)
                    .accessibility_label(format!("Bluetooth connection for {}", info.name)),
            );
        }
        if info.ty == AccessoryType::MarkerControlBoard {
            controls = controls.child(pairing_hint(expires, p));
        }
        let mut next = info.clone();
        next.radio = draft.clone();
        controls
            .child(
                div().flex().child(
                    button(
                        (ElementId::from(format_address(id)), "enroll-radio"),
                        if self.enrolling == Some(id) {
                            "Pairing…"
                        } else if *draft == info.radio {
                            "Pair again"
                        } else {
                            "Move to this connection"
                        },
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(self.edit_pending || !available || !can_enroll)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.enroll(id, next.clone(), cx);
                    })),
                ),
            )
            .child(div().text_xs().text_color(p.fg_muted).child(format!(
                "Saved Bluetooth connection: {}",
                radio_label(self.hub.read(cx), radios, &info.radio),
            )))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_selection_preserves_kind_and_complete_stable_id() {
        for radio in [
            AccessoryRadio::System,
            AccessoryRadio::Native {
                id: "AA:BB:CC:DD:EE:FF".into(),
            },
            AccessoryRadio::Dongle {
                id: "00123456789abcdef".into(),
            },
        ] {
            assert_eq!(parse_radio(&radio_value(&radio)), Some(radio));
        }
        for invalid in ["", "native:", "dongle:", "system:other", "other:id"] {
            assert_eq!(parse_radio(invalid), None);
        }
    }

    #[test]
    fn radio_error_summary_hides_winrt_text_and_truncates_the_rest() {
        let native = AccessoryRadio::System;
        assert_eq!(
            radio_error_summary(&native, "WinRT error: 0x800710DF (The device is not ready)"),
            BLUETOOTH_OFF_SUMMARY,
        );
        let long = format!("{}\nsecond line", "x".repeat(200));
        let summary = radio_error_summary(&native, &long);
        assert!(summary.ends_with(&format!("({}…)", "x".repeat(120))));
        assert!(!summary.contains("second"));
        assert_eq!(
            radio_error_summary(&native, "scan timed out"),
            "Odyssey couldn't use this computer's Bluetooth. Turn Bluetooth off, then turn it back on. (scan timed out)",
        );
        assert_eq!(
            radio_error_summary(&AccessoryRadio::Dongle { id: "A".into() }, "no adapter"),
            "Odyssey couldn't use this dongle. Unplug it, then plug it back in. (no adapter)",
        );
    }

    #[test]
    fn fixed_radio_never_resolves_to_another_default_radio() {
        let selected = AccessoryRadio::Dongle {
            id: "unplugged".into(),
        };
        let default = AccessoryRadioInfo {
            radio: AccessoryRadio::Native {
                id: "native-address".into(),
            },
            name: "Native radio".into(),
            is_default: true,
            available: true,
            accessory_supported: true,
            connected_accessories: 9,
            connecting_accessories: 1,
            connected_trackers: 0,
            capacity: None,
            accessory_capacity: None,
            connections: Vec::new(),
            nearby: Vec::new(),
            error: None,
        };
        let mut radios = vec![default];
        assert!(find_radio(&radios, &selected).is_none());
        assert_eq!(
            find_radio(&radios, &AccessoryRadio::System).map(|radio| &radio.radio),
            Some(&radios[0].radio),
        );
        let mut unavailable = radios[0].clone();
        unavailable.radio = selected.clone();
        unavailable.is_default = false;
        unavailable.available = false;
        radios.push(unavailable);
        let resolved = find_radio(&radios, &selected).unwrap();
        assert_eq!(resolved.radio, selected);
        assert!(!resolved.available);
    }
}
