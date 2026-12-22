//! The BLE or USB selector for trackers that can switch their events transport.

use gpui::{
    Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use odyssey_hub_common::device::{Device, EventsTransport};

use super::op_status::{OpStatus, rpc_failure, status_line};
use super::product_ids::supports_transport_switching;
use crate::components::ui::{ButtonKind, button};
use crate::hub::HubHandle;
use crate::runtime;
use crate::theme::palette;

/// The transport mode selector (BLE or USB) for ATS Lite and Lite1 devices.
///
/// The selector only needs a control link, so it is available without USB events.
/// Firmware that picks its link automatically does not get a selector.
pub(crate) struct TransportModePanel {
    device: Device,
    /// Distinguishes this panel's element ids from other rows'.
    key: String,
    details_open: bool,
    status: OpStatus,
    /// The mode the user asked for, `None` when there is no override. Cleared
    /// once the device shows that mode, which happens after the reboot.
    user_pending_usb: Option<bool>,
    switching: bool,
}

impl TransportModePanel {
    pub(crate) fn new(device: Device, _cx: &mut Context<Self>) -> Self {
        Self {
            key: hex::encode(device.uuid),
            device,
            details_open: false,
            status: OpStatus::Idle,
            user_pending_usb: None,
            switching: false,
        }
    }

    pub(crate) fn set_device(&mut self, device: Device, cx: &mut Context<Self>) {
        if device == self.device {
            return;
        }
        self.device = device;
        let device_is_usb = self.device_is_usb();
        if self.user_pending_usb == Some(device_is_usb) {
            self.user_pending_usb = None;
            let mode = if device_is_usb { "USB" } else { "Bluetooth" };
            self.status = OpStatus::Done(format!("Connected by {mode}"));
        }
        cx.notify();
    }

    fn device_is_usb(&self) -> bool {
        self.device.events_transport == EventsTransport::Wired
    }

    /// Asks the hub to switch the device's events transport and reports
    /// progress through `status`. The device reboots, so success only means
    /// "requested".
    fn switch_mode(&mut self, usb_mode: bool, cx: &mut Context<Self>) {
        if self.switching {
            return;
        }
        self.switching = true;
        self.status = OpStatus::Busy("Changing tracker connection…".into());
        cx.notify();
        let Some(client) = cx.global::<HubHandle>().0.read(cx).client() else {
            tracing::warn!("set_transport_mode failed: not connected to the hub");
            self.user_pending_usb = None;
            self.status = rpc_failure(
                "change how the tracker connects",
                &"not connected to the hub",
            );
            self.switching = false;
            return;
        };
        let device = self.device.clone();
        cx.spawn(async move |this, cx| {
            let result =
                runtime::spawn(
                    async move { client.device(device).set_transport_mode(usb_mode).await },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(confirmed_usb)) => {
                        let mode = if confirmed_usb { "USB" } else { "Bluetooth" };
                        if this.device_is_usb() == confirmed_usb {
                            this.user_pending_usb = None;
                            this.status = OpStatus::Done(format!("Connected by {mode}"));
                        } else {
                            this.user_pending_usb = Some(confirmed_usb);
                            this.status = OpStatus::Busy(format!(
                                "Switching to {mode}. Wait for the tracker to restart and reconnect."
                            ));
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::error!("set_transport_mode failed: {error:#}");
                        this.user_pending_usb = None;
                        this.status = rpc_failure("change how the tracker connects", &error);
                    }
                    Err(error) => {
                        tracing::error!("set_transport_mode task failed: {error}");
                        this.user_pending_usb = None;
                        this.status = rpc_failure("change how the tracker connects", &error);
                    }
                }
                this.switching = false;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for TransportModePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let should_render = supports_transport_switching(self.device.product_id)
            && self.device.control
            && !self.device.auto_transport;
        if !should_render {
            return div();
        }
        let palette = &palette(cx);
        // The displayed mode prefers the user's request while the reboot is
        // pending, and otherwise follows the device.
        let pending_usb = self
            .user_pending_usb
            .unwrap_or_else(|| self.device_is_usb());
        let key = &self.key;
        let mode_button = |name: &str, label: &'static str, usb_mode: bool| {
            let active = pending_usb == usb_mode;
            button(
                SharedString::from(format!("transport-{name}-{key}")),
                label,
                if active {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                palette,
            )
            .small()
            .disabled(self.switching)
            .on_click(cx.listener(move |this, _, _, cx| {
                if !active {
                    this.switch_mode(usb_mode, cx);
                }
            }))
        };

        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_sm()
                            .text_color(palette.fg)
                            .child("How the tracker connects"),
                    )
                    .child(mode_button("bluetooth", "Use Bluetooth", false))
                    .child(mode_button("usb", "Use USB", true)),
            )
            .child(div().text_xs().text_color(palette.fg_muted).child(if pending_usb {
                "Selecting Use Bluetooth restarts the tracker. Make sure it's paired with the Odyssey dongle first."
            } else {
                "Selecting Use USB restarts the tracker. Connect it directly to this computer using the USB cable first."
            }))
            .child(status_line(
                &self.status,
                format!("transport-details-{key}"),
                self.details_open,
                cx.listener(|this, _, _, cx| {
                    this.details_open = !this.details_open;
                    cx.notify();
                }),
                palette,
            ))
    }
}
