//! The Pairing page: every dongle and device that can be paired.

mod bonds_panel;
mod device_row;
mod dongle_row;
mod pair_buttons;
mod pairing_state;

use std::collections::HashMap;

use device_row::DeviceRow;
use dongle_row::DongleRow;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement as _, ParentElement as _, Render,
    Styled as _, Window, div,
};

use crate::components::ui::{ButtonKind, button, card, card_title, page};
use crate::hub::{Hub, HubHandle};
use crate::theme::palette;

/// The font of ids and addresses.
const MONO_FONT: &str = if cfg!(windows) {
    "Consolas"
} else {
    "monospace"
};

pub(crate) enum PairingEvent {
    Done,
}

impl EventEmitter<PairingEvent> for PairingView {}

pub(crate) struct PairingView {
    hub: Entity<Hub>,
    // A row keeps its status and pending command for as long as its dongle or
    // device is listed, so rows are keyed rather than rebuilt.
    dongle_rows: HashMap<String, Entity<DongleRow>>,
    device_rows: HashMap<[u8; 6], Entity<DeviceRow>>,
}

impl PairingView {
    pub(crate) fn new(_window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        cx.observe(&hub, |_, _, cx| cx.notify()).detach();
        Self {
            hub,
            dongle_rows: HashMap::new(),
            device_rows: HashMap::new(),
        }
    }
}

impl Render for PairingView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl gpui::IntoElement {
        let p = &palette(cx);
        let hub = self.hub.clone();
        let (dongles, devices) = {
            let hub = hub.read(cx);
            (hub.dongles.clone(), hub.devices.clone())
        };

        self.dongle_rows
            .retain(|id, _| dongles.iter().any(|dongle| dongle.id == *id));
        self.device_rows
            .retain(|uuid, _| devices.iter().any(|device| device.uuid == *uuid));

        let mut sections = Vec::new();
        sections.push(
            div()
                .child(
                    button("pairing-done", "Back to Setup", ButtonKind::Secondary, p)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(PairingEvent::Done))),
                )
                .into_any_element(),
        );

        if dongles.is_empty() && devices.is_empty() {
            sections.push(
                card(p)
                    .child(card_title(p, "Nothing to pair yet").mb_1())
                    .child(
                        div()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .child("Plug a dongle or tracker into this computer."),
                    )
                    .into_any_element(),
            );
        }

        if !dongles.is_empty() {
            let rows = dongles.iter().map(|dongle| {
                self.dongle_rows
                    .entry(dongle.id.clone())
                    .or_insert_with(|| {
                        cx.new(|cx| DongleRow::new(hub.clone(), dongle.id.clone(), cx))
                    })
                    .clone()
            });
            sections.push(
                card(p)
                    .child(card_title(p, "Dongles").mb_3())
                    .child(div().flex().flex_col().gap_2().children(rows))
                    .into_any_element(),
            );
        }

        if !devices.is_empty() {
            let rows = devices.iter().map(|device| {
                let label = crate::views::device_label_in(device, &devices);
                let row = self
                    .device_rows
                    .entry(device.uuid)
                    .or_insert_with(|| {
                        cx.new(|cx| DeviceRow::new(hub.clone(), device.clone(), label.clone(), cx))
                    })
                    .clone();
                row.update(cx, |row, cx| row.set_device(device.clone(), label, cx));
                row
            });
            sections.push(
                card(p)
                    .child(card_title(p, "Trackers").mb_3())
                    .child(div().flex().flex_col().gap_2().children(rows))
                    .into_any_element(),
            );
        }

        page(
            p,
            "Pair tracker",
            Some(
                "1. Plug the dongle and tracker into this computer.\n\
                 2. Select Start pairing next to the dongle.\n\
                 3. Press the button on the tracker, or select Start pairing next to the tracker.\n\
                 4. Keep the tracker near the dongle. Pairing can take up to 2 minutes.\n\
                 5. If pairing fails, select Pair again. When you're done, select Back to Setup."
                    .into(),
            ),
            sections,
        )
    }
}
