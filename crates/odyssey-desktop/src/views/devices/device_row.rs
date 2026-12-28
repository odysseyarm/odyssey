//! A connected device: its name, firmware, battery and settings.
//!
//! An entity of its own so the rename field and the settings panels keep their
//! state while the device list around them changes.

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, Context, Div, Entity,
    InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, pulsating_between, px,
};
use odyssey_hub_common::device::{
    Availability, Device, DeviceGate, DfuMode, EventsTransport, Transport,
};

use super::firmware_state::FirmwareManifestModel;
use super::mount::Mount;
use super::pairing::{BondsChanged, BondsPanel, PairTarget, PairingControls};
use crate::components::firmware_update::{
    FirmwareUpdateManager, UpdateTicker, device_firmware_update,
};
use crate::components::image_viewer::ImageViewer;
use crate::components::sensor_settings::{SensorSettings, TransportModePanel};
use crate::components::ui::{Button, ButtonKind, button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::{MOTION_STATUS_PULSE, Palette};
use crate::views::device_label::{
    can_pair, format_address, gate_message, linux_guide_button, transport_name,
};

/// The firmware version shown for a device until it reports its own.
const UNKNOWN_FIRMWARE_VERSION: [u32; 3] = [0, 0, 0];

/// What to add after the transport name when the device is reached some other
/// way than the name says.
fn transport_suffix(device: &Device) -> &'static str {
    match (device.transport, device.events_transport) {
        (Transport::Usb, EventsTransport::Bluetooth) => " (aim data over Bluetooth)",
        (Transport::UsbMux, _) if device.control => " (also connected by USB)",
        _ => "",
    }
}

pub(super) struct ConnectedDeviceRow {
    hub: Entity<Hub>,
    device: Device,
    manifest: Entity<FirmwareManifestModel>,
    manager: FirmwareUpdateManager,
    is_updating: bool,
    sensor_settings: Entity<SensorSettings>,
    transport_panel: Entity<TransportModePanel>,
    pairing: Entity<PairingControls>,
    /// Read from the tracker the first time its settings open.
    bonds: Option<Entity<BondsPanel>>,
    mount: Option<Entity<Mount>>,
    /// The settings that most people never need show.
    advanced_open: bool,
    image_viewer: Entity<ImageViewer>,
    /// The rename field. Shown only while `editing`.
    name_input: Entity<InputState>,
    editing: bool,
    renamed: bool,
    rename_error: Option<String>,
    rename_pending: bool,
    _subscriptions: Vec<Subscription>,
}

impl ConnectedDeviceRow {
    pub(super) fn new(
        device: Device,
        hub: Entity<Hub>,
        manifest: Entity<FirmwareManifestModel>,
        manager: FirmwareUpdateManager,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let is_updating = manager.is_updating(device.uuid);
        let name_input = cx.new(|cx| InputState::new(window, cx));
        let sensor_settings = cx.new(|cx| SensorSettings::new(device.clone(), window, cx));
        let transport_panel = cx.new(|cx| TransportModePanel::new(device.clone(), cx));
        let image_viewer = cx.new(|cx| ImageViewer::new(device.clone(), is_updating, cx));
        let (_, ticker): (_, Entity<UpdateTicker>) = FirmwareUpdateManager::global(cx);

        let pairing =
            cx.new(|cx| PairingControls::new(hub.clone(), PairTarget::Device(device.clone()), cx));

        let subscriptions = vec![
            // Battery and the net core reading arrive through the hub.
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&manifest, |_, _, cx| cx.notify()),
            cx.observe(&pairing, |_, _, cx| cx.notify()),
            cx.observe(&sensor_settings, |_, _, cx| cx.notify()),
            cx.subscribe(&pairing, |this, _, _: &BondsChanged, cx| {
                if let Some(bonds) = &this.bonds {
                    bonds.update(cx, BondsPanel::refresh);
                }
            }),
            cx.observe(&ticker, |this, _, cx| this.refresh_updating(cx)),
            cx.subscribe_in(&name_input, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_rename(cx);
                }
            }),
        ];
        Self {
            hub,
            device,
            manifest,
            manager,
            is_updating,
            sensor_settings,
            transport_panel,
            pairing,
            bonds: None,
            mount: None,
            advanced_open: false,
            image_viewer,
            name_input,
            editing: false,
            renamed: false,
            rename_error: None,
            rename_pending: false,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn reread_exposure(&self, cx: &Context<'_, super::DevicesView>) {
        self.sensor_settings.read(cx).reread_exposure();
    }

    pub(super) fn pairing(&self) -> Entity<PairingControls> {
        self.pairing.clone()
    }

    pub(super) fn set_device(&mut self, device: Device, cx: &mut Context<'_, Self>) {
        if self.device != device {
            self.pairing.update(cx, |pairing, _| {
                pairing.retarget(PairTarget::Device(device.clone()));
            });
            if let Some(bonds) = &self.bonds {
                bonds.update(cx, |bonds, cx| bonds.set_device(device.clone(), cx));
            }
        }
        if let Some(mount) = &self.mount {
            mount.update(cx, |mount, cx| mount.set_device(device.clone(), cx));
        }
        self.device = device.clone();
        self.sensor_settings
            .update(cx, |panel, cx| panel.set_device(device.clone(), cx));
        self.transport_panel
            .update(cx, |panel, cx| panel.set_device(device.clone(), cx));
        let is_updating = self.is_updating;
        self.image_viewer
            .update(cx, |viewer, cx| viewer.set_state(device, is_updating, cx));
        cx.notify();
    }

    fn refresh_updating(&mut self, cx: &mut Context<'_, Self>) {
        let is_updating = self.manager.is_updating(self.device.uuid);
        if is_updating != self.is_updating {
            self.is_updating = is_updating;
            let device = self.device.clone();
            self.image_viewer
                .update(cx, |viewer, cx| viewer.set_state(device, is_updating, cx));
        }
        cx.notify();
    }

    /// Reads what the settings show, each time they open.
    pub(super) fn open(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(bonds) = &self.bonds {
            bonds.update(cx, BondsPanel::refresh);
        } else if can_pair(&self.device) {
            let (hub, device) = (self.hub.clone(), self.device.clone());
            let bonds = cx.new(|cx| BondsPanel::new(hub, device, cx));
            cx.observe(&bonds, |_, _, cx| cx.notify()).detach();
            self.bonds = Some(bonds);
        }
        if let Some(mount) = &self.mount {
            mount.update(cx, Mount::refresh);
        } else {
            let (hub, device) = (self.hub.clone(), self.device.clone());
            let mount = cx.new(|cx| Mount::new(hub, device, cx));
            cx.observe(&mount, |_, _, cx| cx.notify()).detach();
            self.mount = Some(mount);
        }
        self.advanced_open = false;
        self.sensor_settings.update(cx, |settings, _| {
            settings.set_open(false);
            settings.show_exposure();
        });
        cx.notify();
    }

    fn toggle_advanced(&mut self, cx: &mut Context<'_, Self>) {
        self.advanced_open = !self.advanced_open;
        let open = self.advanced_open;
        self.sensor_settings
            .update(cx, |settings, _| settings.set_open(open));
        cx.notify();
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let name = self.device.name().to_string();
        self.name_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        self.renamed = false;
        self.rename_error = None;
        self.editing = true;
        cx.notify();
    }

    /// One rename is sent at a time, with an owned client handle rather than
    /// anything of the hub held across the RPC.
    fn submit_rename(&mut self, cx: &mut Context<'_, Self>) {
        if !self.editing || self.rename_pending {
            return;
        }
        self.rename_pending = true;
        self.editing = false;
        let name = self.name_input.read(cx).value().to_string();
        let device = self.device.clone();
        let client = self.hub.read(cx).client();
        let rename = runtime::spawn(async move {
            let Some(client) = client else {
                tracing::warn!("Failed to rename device: not connected to the hub");
                return Err("Odyssey isn't ready yet. Wait a moment and try again.".to_owned());
            };
            client
                .device(device)
                .set_device_name(name)
                .await
                .map_err(|e| {
                    tracing::error!("Failed to rename device: {e}");
                    e.to_string()
                })
        });
        cx.spawn(async move |this, cx| {
            let outcome = rename
                .await
                .unwrap_or_else(|e| Err(format!("Couldn't rename the device. Try again. ({e})")));
            let _ = this.update(cx, |this, cx| {
                match outcome {
                    Ok(()) => this.renamed = true,
                    Err(error) => this.rename_error = Some(error),
                }
                this.rename_pending = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn status_dot(&self, p: &Palette, reduce_motion: bool) -> AnyElement {
        let dot = || div().size_2().rounded_full();
        let id = SharedString::from(format!("dot-{:02x?}", self.device.uuid));
        let pulse = |color| {
            let dot = dot().id(id.clone()).bg(color);
            if reduce_motion {
                dot.into_any_element()
            } else {
                dot.with_animation(
                    id.clone(),
                    Animation::new(MOTION_STATUS_PULSE)
                        .repeat()
                        .with_easing(pulsating_between(0.4, 1.0)),
                    Styled::opacity,
                )
                .into_any_element()
            }
        };
        if self.is_updating {
            pulse(p.accent)
        } else if self.device.dfu == DfuMode::Bootloader || self.device.gate != DeviceGate::None {
            pulse(p.warning)
        } else {
            dot().bg(p.success).into_any_element()
        }
    }

    /// The device's label, which turns into a text field to rename it.
    fn device_name(&self, p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        if self.editing && self.device.gate != DeviceGate::Unknown {
            return div()
                .flex()
                .items_center()
                .gap_3()
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.editing = false;
                        cx.notify();
                    }
                }))
                .child(div().w(px(192.0)).child(Input::new(&self.name_input)))
                .child(
                    div()
                        .id("cancel-rename")
                        .cursor_pointer()
                        .text_xs()
                        .text_color(p.fg_muted)
                        .hover(|s| s.text_color(p.fg_strong))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.editing = false;
                            cx.notify();
                        }))
                        .child("✕"),
                )
                .into_any_element();
        }

        let hub = self.hub.read(cx);
        let label = crate::views::device_label_in(&self.device, &hub.devices);
        let mut name = div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().text_sm().text_color(p.fg).child(label));
        if self.device.gate != DeviceGate::Unknown
            && self.device.control
            && self.device.availability.rename != Availability::Unavailable
        {
            let pending = self.rename_pending;
            let mut pencil = div()
                .id("rename")
                .text_xs()
                .text_color(p.fg_muted)
                .child("✎");
            pencil = if pending {
                pencil.opacity(0.5)
            } else {
                pencil
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.accent_ink))
                    .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)))
            };
            name = name.child(pencil);
        } else if self.device.availability.rename == Availability::Unavailable {
            name = name.child(
                div()
                    .text_xs()
                    .text_color(p.warning_ink)
                    .child("This firmware doesn’t support renaming."),
            );
        }
        if self.renamed {
            name = name.child(
                div()
                    .text_xs()
                    .italic()
                    .text_color(p.warning_ink)
                    .child("The new name appears after the device restarts"),
            );
        }
        if let Some(error) = &self.rename_error {
            name = name.child(
                div()
                    .text_xs()
                    .text_color(p.danger_ink)
                    .child(error.clone()),
            );
        }
        name.into_any_element()
    }
}

impl ConnectedDeviceRow {
    /// Its name, how it connects, its firmware and any update, and its battery.
    pub(super) fn summary(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Div {
        let device = &self.device;
        let firmware_version = device.firmware_version;
        let battery = self.hub.read(cx).battery_states.get(&device.uuid).copied();

        let firmware_row = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(div().text_color(p.fg_muted).child("Firmware:"))
            .child(if let Some(version) = device.firmware_identity.known() {
                div().text_color(p.fg).child(version.to_string())
            } else if firmware_version != UNKNOWN_FIRMWARE_VERSION {
                div().text_color(p.fg).child(format!(
                    "{}.{}.{}",
                    firmware_version[0], firmware_version[1], firmware_version[2]
                ))
            } else {
                div().italic().text_color(p.fg_muted).child("Not available")
            });

        let manifest = self.manifest.read(cx).manifest.clone();
        let update = device_firmware_update(
            device,
            manifest.as_ref(),
            &self.manager,
            self.hub.read(cx).client(),
            p,
        );

        let mut row = div()
            .relative()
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
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(self.status_dot(p, cx.reduce_motion()))
                            .child(self.device_name(p, cx)),
                    )
                    .child(div().text_xs().text_color(p.fg_muted).child(format!(
                        "{}{}",
                        transport_name(device.transport),
                        transport_suffix(device)
                    ))),
            )
            .child(firmware_row);
        if let Some(message) =
            gate_message(device.gate).filter(|_| device.gate != DeviceGate::UpdateRequired)
        {
            row = row.child(div().text_xs().text_color(p.warning_ink).child(message));
        }
        if device.gate == DeviceGate::NoUsbPermission {
            row = row.child(div().flex().child(linux_guide_button("linux-guide", p)));
        }
        if let Some((percent, charging)) = battery {
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(div().text_color(p.fg_muted).child("Battery:"))
                    .child(div().text_color(p.fg).child(format!("{percent}%")))
                    .child(
                        div()
                            .text_color(if charging { p.success_ink } else { p.fg_muted })
                            .child(if charging { "Charging" } else { "Not charging" }),
                    ),
            );
        } else if device.availability.battery == Availability::Unavailable {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(p.fg_muted)
                    .child("This tracker can’t report its battery level to this app."),
            );
        }
        row.child(update)
    }

    /// Its exposure and mount, then everything most people never need. `zero` opens Zero tracker, and
    /// `screens` chooses the screens it uses.
    pub(super) fn settings(
        &self,
        zero: Button,
        screens: Option<Div>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<Div> {
        let device = &self.device;
        if device.gate != DeviceGate::None {
            return None;
        }
        let exposure = if device.availability.camera_settings == Availability::Unavailable {
            Some(
                div()
                    .text_sm()
                    .text_color(p.warning_ink)
                    .child("This firmware doesn’t support changing camera settings in this app."),
            )
        } else {
            self.sensor_settings
                .update(cx, |settings, cx| settings.exposure(p, cx))
        };
        let mount = self
            .mount
            .as_ref()
            .and_then(|mount| mount.read(cx).show(zero, p));
        let label = if self.advanced_open {
            "▾ Advanced settings"
        } else {
            "▸ Advanced settings"
        };
        let toggle = button("advanced-settings", label, ButtonKind::Secondary, p)
            .small()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_advanced(cx)));
        let divided = || div().border_t_1().border_color(p.line).pt_3();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .children(exposure.map(|exposure| divided().child(exposure)))
                .children(mount.map(|mount| divided().child(mount)))
                .child(divided().flex().child(toggle))
                .when(self.advanced_open, |settings| {
                    settings.children(screens).children(self.advanced(p, cx))
                }),
        )
    }

    /// How it sees and detects shots, then how it connects and what it is paired with.
    fn advanced(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Vec<AnyElement> {
        let device = &self.device;
        let mut parts = Vec::new();
        if device.availability.camera_settings != Availability::Unavailable {
            parts.push(self.sensor_settings.clone().into_any_element());
        }
        if device.dfu != DfuMode::Application || device.control {
            parts.push(self.image_viewer.clone().into_any_element());
        }
        parts.push(self.transport_panel.clone().into_any_element());
        if let Some(bonds) = &self.bonds {
            let (forget_all, status) = self.pairing.update(cx, |pairing, cx| {
                (pairing.forget_all(p, cx), pairing.status().to_owned())
            });
            parts.push(bonds.clone().into_any_element());
            if bonds.read(cx).offers_forget_all() {
                parts.push(forget_all.into_any_element());
            }
            if !status.is_empty() {
                let status = div().text_xs().text_color(p.fg_muted).child(status);
                parts.push(status.into_any_element());
            }
        }
        let address = format!("Address: {}", format_address(device.uuid));
        let address = div().text_xs().text_color(p.fg_muted).child(address);
        parts.push(address.into_any_element());
        parts
    }
}
