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

/// What to tell the user about a dongle or this computer's Bluetooth.
pub(crate) fn radio_problem_text(radio: &AccessoryRadio, problem: &AccessoryProblem) -> String {
    let advice = if matches!(radio, AccessoryRadio::Dongle { .. }) {
        "Odyssey couldn't use this dongle. Unplug it, then plug it back in."
    } else {
        "Odyssey couldn't use this computer's Bluetooth. Turn Bluetooth off, then turn it back on."
    };
    problem_text(problem, advice)
}

/// What to tell the user about an accessory that uses `radio` and is in `state`.
pub(crate) fn accessory_problem_text(
    radio: &AccessoryRadio,
    state: AccessoryConnectionState,
    problem: &AccessoryProblem,
) -> String {
    if state == AccessoryConnectionState::RadioUnavailable {
        return radio_problem_text(radio, problem);
    }
    problem_text(
        problem,
        "Make sure the accessory is turned on and within range. Odyssey keeps trying to connect.",
    )
}

/// The hub words what it knows for the user. Everything else names a call of the system or a step
/// of the protocol, so it needs `advice`.
fn problem_text(problem: &AccessoryProblem, advice: &str) -> String {
    match problem {
        AccessoryProblem::Other(error) => with_detail(advice, error),
        known => known.to_string(),
    }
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
                        if this.is_changing(id) {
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

    /// Which connection an accessory uses, and the button that pairs it with another one.
    pub(super) fn radio_row(
        &self,
        id: [u8; 6],
        info: &AccessoryInfo,
        radios: &[AccessoryRadioInfo],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let draft = self.radio_drafts.get(&id).unwrap_or(&info.radio);
        let moves = *draft != info.radio;
        let available = find_radio(radios, draft)
            .is_some_and(|radio| radio.available && radio.accessory_supported);
        let expires = pairing_expiry(radios, draft, id);
        let is_board = info.ty == AccessoryType::MarkerControlBoard;
        let ready = !is_board || pairing_window(expires, unix_time_ms()) == PairingWindow::Open;
        let select = self.radio_selects.get(&id).map(|select| {
            self.dropdown(
                id,
                select,
                format!("Bluetooth connection for {}", info.name),
            )
        });
        let next = NewAccessory {
            name: info.name.clone(),
            ty: info.ty,
            radio: draft.clone(),
        };
        let label = if self.enrolling == Some(id) {
            "Pairing…"
        } else if moves {
            "Move"
        } else {
            "Pair again"
        };
        let pair = button("enroll-radio", label, ButtonKind::Secondary, p)
            .small()
            .disabled(self.is_radio_busy() || self.is_changing(id) || !available || !ready)
            .on_click(cx.listener(move |this, _, _, cx| this.enroll(id, next.clone(), cx)));
        let hint = if is_board {
            Some(pairing_hint(expires, p).0)
        } else {
            moves.then(|| {
                let saved = radio_label(self.hub.read(cx), radios, &info.radio);
                format!("Now on {saved}")
            })
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            .children(select)
            .child(pair);
        ui::row(p, "Connection", hint.map(Into::into), controls).into_any_element()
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
    fn a_known_problem_is_told_as_it_is_and_others_get_advice() {
        let dongle = AccessoryRadio::Dongle { id: "A".into() };
        let off = AccessoryProblem::RadioOff;
        assert_eq!(
            radio_problem_text(&AccessoryRadio::System, &off),
            off.to_string()
        );
        let long = format!("{}\nsecond line", "x".repeat(200));
        let text = radio_problem_text(&AccessoryRadio::System, &long.into());
        assert!(text.ends_with(&format!("({}…)", "x".repeat(120))));
        assert!(!text.contains("second"));
        assert_eq!(
            radio_problem_text(&AccessoryRadio::System, &"scan timed out".into()),
            "Odyssey couldn't use this computer's Bluetooth. Turn Bluetooth off, then turn it back on. (scan timed out)",
        );
        let no_reply = "no reply".into();
        let on_the_dongle =
            "Odyssey couldn't use this dongle. Unplug it, then plug it back in. (no reply)";
        assert_eq!(radio_problem_text(&dongle, &no_reply), on_the_dongle);
        assert_eq!(
            accessory_problem_text(
                &dongle,
                AccessoryConnectionState::RadioUnavailable,
                &no_reply
            ),
            on_the_dongle,
        );
        // The dongle works, so it isn't to blame.
        assert_eq!(
            accessory_problem_text(&dongle, AccessoryConnectionState::Failed, &no_reply),
            "Make sure the accessory is turned on and within range. Odyssey keeps trying to connect. (no reply)",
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
            problem: None,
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
