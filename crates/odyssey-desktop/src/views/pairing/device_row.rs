//! A device that pairs with a controller, and its pairing controls.

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};
use odyssey_hub_common::device::Device;

use super::MONO_FONT;
use super::bonds_panel::BondsPanel;
use super::pair_buttons::{BondsChanged, PairingControls};
use super::pairing_state::PairTarget;
use crate::hub::Hub;
use crate::theme::{RADIUS, palette};

pub(super) struct DeviceRow {
    device: Device,
    label: String,
    controls: Entity<PairingControls>,
    bonds: Entity<BondsPanel>,
}

impl DeviceRow {
    pub(super) fn new(
        hub: Entity<Hub>,
        device: Device,
        label: String,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let target = PairTarget::Device(device.clone());
        let controls = cx.new(|cx| PairingControls::new(hub.clone(), target, cx));
        cx.observe(&controls, |_, _, cx| cx.notify()).detach();
        let bonds = cx.new(|cx| BondsPanel::new(hub, device.clone(), cx));
        cx.subscribe(&controls, |this, _, _: &BondsChanged, cx| {
            this.bonds.update(cx, BondsPanel::refresh);
        })
        .detach();
        Self {
            device,
            label,
            controls,
            bonds,
        }
    }

    /// Follows the hub's latest view of the device, so commands address it as
    /// it is now.
    pub(super) fn set_device(&mut self, device: Device, label: String, cx: &mut Context<'_, Self>) {
        if self.device == device && self.label == label {
            return;
        }
        let changed_device = self.device != device;
        self.label = label;
        if changed_device {
            let target = PairTarget::Device(device.clone());
            self.device = device.clone();
            self.controls
                .update(cx, |controls, _| controls.retarget(target));
            self.bonds
                .update(cx, |bonds, cx| bonds.set_device(device, cx));
        }
        cx.notify();
    }
}

impl Render for DeviceRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &palette(cx);
        let status = self.controls.read(cx).status().to_string();
        let mut label = div().flex().flex_col().flex_1().min_w_0().gap_1().child(
            div()
                .text_sm()
                .font_family(MONO_FONT)
                .text_color(p.fg)
                .child(self.label.clone()),
        );
        if !status.is_empty() {
            label = label.child(
                div()
                    .text_xs()
                    .italic()
                    .text_color(p.fg_muted)
                    .child(status),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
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
                    .child(label)
                    .child(self.controls.clone()),
            )
            .child(self.bonds.clone())
    }
}
