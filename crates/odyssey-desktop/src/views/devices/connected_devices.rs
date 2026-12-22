//! The list of devices the hub reports, plus any being updated that it does not.

use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement as _, ParentElement as _,
    Styled as _, TestSupportExt as _, div,
};

use super::{DevicesEvent, DevicesView};
use crate::components::firmware_update::{dongle_discovery_error, updating_device_row};
use crate::components::ui;
use crate::theme::Palette;

impl DevicesView {
    /// Why no update can be offered. It comes last, because everything else still works.
    pub(super) fn updates_unavailable(
        &self,
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let problems: Vec<String> = self
            .manifest
            .read(cx)
            .error
            .clone()
            .into_iter()
            .chain(dongle_discovery_error(&self.manager))
            .collect();
        if problems.is_empty() {
            return None;
        }
        Some(
            ui::card(p)
                .id("firmware-status")
                .test_support()
                .gap_1()
                .child(ui::card_title(p, "Firmware updates unavailable"))
                .children(
                    problems
                        .into_iter()
                        .map(|problem| div().text_sm().text_color(p.fg_muted).child(problem)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn connected_devices(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        let devices = self.hub.read(cx).devices.clone();
        let updating = self.manager.get_visible_updates();
        if devices.is_empty() && updating.is_empty() {
            return ui::card(p)
                .gap_3()
                .child(ui::card_title(p, "No devices connected"))
                .child(div().text_sm().text_color(p.fg_muted).child(
                    "Connect a tracker to this computer using its USB cable, or pair it with a dongle. If a device plugged in by USB doesn't show up here, check it with USB diagnostics.",
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.pair_tracker_button(ui::ButtonKind::Primary, p, cx))
                        .child(
                            ui::button(
                                "open-usb-diagnostics",
                                "USB diagnostics",
                                ui::ButtonKind::Ghost,
                                p,
                            )
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::UsbDiagnostics))),
                        ),
                )
                .into_any_element();
        }

        let mut list = div().flex().flex_col().gap_2();
        for device in &devices {
            if let Some(row) = self.rows.get(&device.uuid) {
                list = list.child(row.clone());
            }
        }
        for uuid in updating
            .iter()
            .filter(|uuid| !devices.iter().any(|device| &device.uuid == *uuid))
        {
            list = list.child(updating_device_row(*uuid, &self.manager, p));
        }
        ui::card(p)
            .child(
                div()
                    .mb_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(ui::card_title(p, "Connected devices"))
                    .child(self.pair_tracker_button(ui::ButtonKind::Secondary, p, cx)),
            )
            .child(list)
            .into_any_element()
    }

    fn pair_tracker_button(
        &self,
        kind: ui::ButtonKind,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> ui::Button {
        ui::button("pair-tracker", "Pair tracker", kind, p)
            .small()
            .disabled(self.pairing)
            .on_click(cx.listener(|this, _, _, cx| this.open_pairing(cx)))
    }
}
