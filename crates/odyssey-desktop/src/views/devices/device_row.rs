//! A connected device: its name, firmware, battery and settings.
//!
//! An entity of its own so the rename field and the settings panels keep their
//! state while the device list around them changes.

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::{
    Animation, AnimationExt as _, AnyElement, AppContext as _, Context, Div, Entity, EventEmitter,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, div, pulsating_between, px,
};
use odyssey_hub_common::device::{
    Availability, Device, DeviceGate, DfuMode, EventsTransport, Transport,
};

use super::firmware_state::FirmwareManifestModel;
use super::pairing::{BondsChanged, BondsPanel, PairTarget, PairingControls};
use crate::components::firmware_update::{
    FirmwareUpdateManager, UpdateTicker, device_firmware_update,
};
use crate::components::image_viewer::ImageViewer;
use crate::components::sensor_settings::{OpenScreens, SensorSettings, TransportModePanel};
use crate::components::ui::{ButtonKind, button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::{self, MOTION_STATUS_PULSE, Palette, RADIUS};
use crate::views::device_label::{can_pair, format_address, gate_message, transport_name};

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
    image_viewer: Entity<ImageViewer>,
    /// The rename field. Shown only while `editing`.
    name_input: Entity<InputState>,
    editing: bool,
    renamed: bool,
    rename_error: Option<String>,
    rename_pending: bool,
    settings_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<OpenScreens> for ConnectedDeviceRow {}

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
            cx.subscribe(&sensor_settings, |_, _, _: &OpenScreens, cx| {
                cx.emit(OpenScreens);
            }),
            cx.observe(&pairing, |_, _, cx| cx.notify()),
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
            image_viewer,
            name_input,
            editing: false,
            renamed: false,
            rename_error: None,
            rename_pending: false,
            settings_open: false,
            _subscriptions: subscriptions,
        }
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

    fn toggle_settings(&mut self, cx: &mut Context<'_, Self>) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            if let Some(bonds) = &self.bonds {
                bonds.update(cx, BondsPanel::refresh);
            } else if can_pair(&self.device) {
                let (hub, device) = (self.hub.clone(), self.device.clone());
                let bonds = cx.new(|cx| BondsPanel::new(hub, device, cx));
                cx.observe(&bonds, |_, _, cx| cx.notify()).detach();
                self.bonds = Some(bonds);
            }
        }
        cx.notify();
    }

    /// Opens the camera and shot detection settings for a link from another page.
    pub(super) fn open_camera_settings(&mut self, cx: &mut Context<'_, Self>) {
        if !self.settings_open {
            self.toggle_settings(cx);
        }
        self.sensor_settings.update(cx, SensorSettings::open);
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

impl Render for ConnectedDeviceRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::palette(cx);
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
            .p_3()
            .gap_2()
            .rounded(px(RADIUS))
            .bg(p.surface_alt)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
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
        row = row.child(update);
        if device.gate != DeviceGate::None {
            return row;
        }
        row = row.child(
            div().flex().child(
                button(
                    ("device-settings", cx.entity_id()),
                    if self.settings_open {
                        "Hide settings"
                    } else {
                        "Settings"
                    },
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.toggle_settings(cx))),
            ),
        );
        if self.settings_open {
            row = row.child(self.settings(p, cx));
        }
        row
    }
}

impl ConnectedDeviceRow {
    /// How it sees and detects shots, then how it connects and what it is paired with.
    fn settings(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Div {
        let device = &self.device;
        let mut settings = div()
            .flex()
            .flex_col()
            .gap_3()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .child(
                if device.availability.camera_settings == Availability::Unavailable {
                    div()
                        .text_sm()
                        .text_color(p.warning_ink)
                        .child(
                            "This firmware doesn’t support changing camera settings in this app.",
                        )
                        .into_any_element()
                } else {
                    self.sensor_settings.clone().into_any_element()
                },
            );
        if device.dfu != DfuMode::Application || device.control {
            settings = settings.child(self.image_viewer.clone());
        }
        settings = settings.child(self.transport_panel.clone());
        if let Some(bonds) = &self.bonds {
            let (forget_all, status) = self.pairing.update(cx, |pairing, cx| {
                (pairing.forget_all(p, cx), pairing.status().to_owned())
            });
            settings = settings.child(bonds.clone());
            if bonds.read(cx).offers_forget_all() {
                settings = settings.child(forget_all);
            }
            if !status.is_empty() {
                settings = settings.child(div().text_xs().text_color(p.fg_muted).child(status));
            }
        }
        settings.child(
            div()
                .text_xs()
                .text_color(p.fg_muted)
                .child(format!("Address: {}", format_address(device.uuid))),
        )
    }
}
