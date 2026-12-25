//! Pairing a tracker with a dongle: the steps, each with the buttons it needs.

mod bonds_panel;
mod pair_buttons;
mod pairing_state;

use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, InteractiveElement as _,
    IntoElement as _, ParentElement as _, SharedString, Styled as _, TestSupportExt as _, div, px,
};

pub(super) use self::bonds_panel::BondsPanel;
pub(super) use self::pair_buttons::{BondsChanged, PairingControls};
pub(super) use self::pairing_state::PairTarget;
use super::DevicesView;
use crate::components::ui::{ButtonKind, button, card, card_title};
use crate::theme::{Palette, RADIUS};
use crate::views::device_label::can_pair;
use crate::views::{device_label_in, dongle_message};

/// One dongle or tracker of a step: its name, its pairing button, and what happened last.
fn target(
    name: SharedString,
    controls: &Entity<PairingControls>,
    p: &Palette,
    cx: &mut App,
) -> Div {
    let (pair, status) = controls.update(cx, |controls, cx| {
        (controls.pair_button(p, cx), controls.status().to_owned())
    });
    let mut row = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_3()
        .rounded(px(RADIUS))
        .bg(p.surface_alt)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().text_sm().text_color(p.fg).child(name))
                .child(pair),
        );
    if !status.is_empty() {
        row = row.child(div().text_xs().text_color(p.fg_muted).child(status));
    }
    row
}

impl DevicesView {
    /// Opens the pairing steps at the top of the page.
    pub(super) fn open_pairing(&mut self, cx: &mut Context<'_, Self>) {
        self.pairing = true;
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    fn close_pairing(&mut self, cx: &mut Context<'_, Self>) {
        self.pairing = false;
        let trackers = self.rows.values().map(|row| row.read(cx).pairing());
        for controls in self
            .dongle_pairing
            .values()
            .cloned()
            .chain(trackers)
            .collect::<Vec<_>>()
        {
            controls.update(cx, PairingControls::leave);
        }
        cx.notify();
    }

    /// Keeps the pairing of each dongle for as long as it is listed.
    pub(super) fn sync_dongle_pairing(&mut self, cx: &mut Context<'_, Self>) {
        let ids: Vec<_> = self
            .hub
            .read(cx)
            .dongles
            .iter()
            .map(|dongle| dongle.id.clone())
            .collect();
        self.dongle_pairing.retain(|id, _| ids.contains(id));
        for id in ids {
            if self.dongle_pairing.contains_key(&id) {
                continue;
            }
            let hub = self.hub.clone();
            let controls =
                cx.new(|cx| PairingControls::new(hub, PairTarget::Dongle(id.clone()), cx));
            cx.observe(&controls, |_, _, cx| cx.notify()).detach();
            self.dongle_pairing.insert(id, controls);
        }
    }

    pub(super) fn pairing_card(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        let hub = self.hub.read(cx);
        let dongles: Vec<_> = hub
            .dongles
            .iter()
            .filter(|dongle| dongle_message(dongle.state).is_none())
            .filter_map(|dongle| {
                Some((
                    SharedString::from(format!("Dongle {}", dongle.id)),
                    self.dongle_pairing.get(&dongle.id)?.clone(),
                ))
            })
            .collect();
        let trackers: Vec<_> = hub
            .devices
            .iter()
            .filter(|device| can_pair(device))
            .filter_map(|device| {
                Some((
                    SharedString::from(device_label_in(device, &hub.devices)),
                    self.rows.get(&device.uuid)?.read(cx).pairing(),
                ))
            })
            .collect();
        let replaces = hub
            .dongles
            .iter()
            .any(|dongle| !dongle.bonded_devices.is_empty());
        let step = |text: &'static str| div().text_sm().text_color(p.fg).child(text);
        let missing = |text: &'static str| div().text_sm().text_color(p.fg_muted).child(text);
        let mut steps = card(p)
            .id("pairing")
            .test_support()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(card_title(p, "Pair a tracker with a dongle"))
                    .child(
                        button("pairing-done", "Done", ButtonKind::Primary, p)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.close_pairing(cx))),
                    ),
            )
            .child(step("1. Plug the dongle and tracker into this computer."))
            .child(step("2. Start pairing on the dongle."));
        if dongles.is_empty() {
            steps = steps.child(missing("No dongle found."));
        }
        if replaces {
            steps = steps.child(missing(
                "A dongle works with one tracker. The tracker you pair replaces the one it has.",
            ));
        }
        for (name, controls) in dongles {
            steps = steps.child(target(name, &controls, p, cx));
        }
        steps = steps.child(step("3. Start pairing on the tracker."));
        for (name, controls) in trackers {
            steps = steps.child(target(name, &controls, p, cx));
        }
        steps
            .child(missing(
                "Keep the tracker near the dongle. Pairing can take up to 2 minutes. To use this computer's Bluetooth instead of a dongle, open the tracker's settings and select Pair this computer.",
            ))
            .into_any_element()
    }
}
