//! A connected device: its name, firmware, battery and settings.
//!
//! An entity of its own so the rename field and the settings panels keep their
//! state while the device list around them changes.

use gpui::component::input::{InputEvent, InputState};
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, Subscription, Window, div,
};
use odyssey_hub_common::device::{Availability, Device, DeviceGate, DfuMode};
use odyssey_protocol::DeviceName;

use super::firmware_state::FirmwareManifestModel;
use super::mount::Mount;
use super::pairing::{BondsPanel, Forget, Paired, PairingsForgotten};
use super::sheet::{fact, rename_field};
use crate::components::firmware_update::{
    FirmwareUpdateManager, UpdateTicker, device_firmware_update,
};
use crate::components::image_viewer::ImageViewer;
use crate::components::sensor_settings::SensorSettings;
use crate::components::ui::{self, AlertKind, Button, ButtonKind, button};
use crate::components::wizard::Icon;
use crate::hub::Hub;
use crate::runtime;
use crate::theme::Palette;
use crate::views::device_label::{
    can_pair, format_address, gate_message, linux_guide_button, transport_name,
};

/// The firmware version shown for a device until it reports its own.
const UNKNOWN_FIRMWARE_VERSION: [u32; 3] = [0, 0, 0];

pub(super) struct ConnectedDeviceRow {
    hub: Entity<Hub>,
    device: Device,
    manifest: Entity<FirmwareManifestModel>,
    manager: FirmwareUpdateManager,
    is_updating: bool,
    sensor_settings: Entity<SensorSettings>,
    forget: Entity<Forget>,
    /// Read from the tracker the first time its settings open.
    bonds: Option<Entity<BondsPanel>>,
    mount: Option<Entity<Mount>>,
    /// The settings that most people never need show.
    advanced_open: bool,
    image_viewer: Entity<ImageViewer>,
    /// Shown only while `editing`.
    name_input: Entity<InputState>,
    editing: bool,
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
        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .validate(|typed, _| DeviceName::from_str_lossy(typed).as_str() == typed)
        });
        let sensor_settings = cx.new(|cx| SensorSettings::new(device.clone(), window, cx));
        let image_viewer = cx.new(|cx| ImageViewer::new(device.clone(), is_updating, cx));
        let (_, ticker): (_, Entity<UpdateTicker>) = FirmwareUpdateManager::global(cx);

        let forget = cx.new(|_| Forget::new(hub.clone(), Paired::Tracker(device.clone())));

        let subscriptions = vec![
            // Battery and the net core reading arrive through the hub.
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&manifest, |_, _, cx| cx.notify()),
            cx.observe(&forget, |_, _, cx| cx.notify()),
            cx.observe(&sensor_settings, |_, _, cx| cx.notify()),
            cx.subscribe(&forget, |this, _, _: &PairingsForgotten, cx| {
                this.reload_bonds(cx);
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
            forget,
            bonds: None,
            mount: None,
            advanced_open: false,
            image_viewer,
            name_input,
            editing: false,
            rename_error: None,
            rename_pending: false,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn reread_exposure(&self, cx: &Context<'_, super::DevicesView>) {
        self.sensor_settings.read(cx).reread_exposure();
    }

    /// Asks the tracker again what it is paired with, after that changed.
    pub(super) fn reload_bonds(&self, cx: &mut Context<'_, Self>) {
        if let Some(bonds) = &self.bonds {
            bonds.update(cx, BondsPanel::refresh);
        }
    }

    pub(super) fn set_device(&mut self, device: Device, cx: &mut Context<'_, Self>) {
        if self.device != device {
            self.forget
                .update(cx, |forget, _| forget.set_device(device.clone()));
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
        self.rename_error = None;
        self.editing = true;
        cx.notify();
    }

    /// One rename is sent at a time, with its own handle of the hub rather than anything
    /// of the entity held across the call.
    fn submit_rename(&mut self, cx: &mut Context<'_, Self>) {
        if !self.editing || self.rename_pending {
            return;
        }
        let name = self.name_input.read(cx).value().trim().to_owned();
        self.rename_pending = true;
        self.editing = false;
        let device = self.device.clone();
        let service = self.hub.read(cx).service();
        let rename = runtime::spawn(async move {
            let Some(service) = service else {
                tracing::warn!("Failed to rename device: not connected to the hub");
                return Err("Odyssey isn't ready yet. Wait a moment, then try again.".to_owned());
            };
            service.device(device.uuid).rename(name).await.map_err(|e| {
                tracing::error!("Failed to rename device: {e}");
                format!("Couldn't change the name. Check that the tracker is turned on, then try again. ({e})")
            })
        });
        cx.spawn(async move |this, cx| {
            let outcome = rename
                .await
                .unwrap_or_else(|e| Err(format!("Couldn't change the name. Try again. ({e})")));
            let _ = this.update(cx, |this, cx| {
                this.rename_error = outcome.err();
                this.rename_pending = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Its name, and the field to change it. A tracker takes a name over every connection.
    pub(super) fn name_row(&self, p: &Palette, cx: &Context<'_, Self>) -> AnyElement {
        let row = if self.editing {
            let save = button("save-name", "Save", ButtonKind::Primary, p)
                .small()
                .on_click(cx.listener(|this, _, _, cx| this.submit_rename(cx)));
            let cancel = button("cancel-rename", "Cancel", ButtonKind::Ghost, p)
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.editing = false;
                    cx.notify();
                }));
            let field = rename_field(&self.name_input, save, cancel).on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.editing = false;
                        cx.notify();
                    }
                },
            ));
            ui::row(p, "Name", None, field)
        } else {
            let change = button("rename", "Change", ButtonKind::Secondary, p)
                .small()
                .disabled(
                    self.rename_pending
                        || self.device.availability.rename == Availability::Unavailable,
                )
                .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)));
            let name = match self.device.name() {
                "" => "Not named yet",
                name => name,
            };
            ui::row(p, "Name", Some(name.to_owned().into()), change)
        };
        let error = self.rename_error.clone();
        let error = error.map(|error| ui::alert(AlertKind::Danger, p, error).into_any_element());
        ui::row_with(row, error.into_iter().collect()).into_any_element()
    }
}

impl ConnectedDeviceRow {
    /// Its battery, how it connects and its firmware.
    pub(super) fn facts(
        &self,
        p: &Palette,
        cx: &Context<'_, Self>,
    ) -> Vec<(&'static str, AnyElement)> {
        let device = &self.device;
        let battery = self.hub.read(cx).battery_states.get(&device.uuid).copied();
        let mut facts = Vec::new();
        if let Some((percent, charging)) = battery {
            let battery = ui::battery(percent, charging, p).text_color(p.fg);
            facts.push(("Battery", battery.into_any_element()));
        } else if device.availability.battery == Availability::Unavailable {
            facts.push(("Battery", fact("Not reported")));
        }
        facts.push(("Connection", fact(transport_name(device.transport))));
        let firmware = if let Some(version) = device.firmware_identity.known() {
            version.to_string()
        } else if device.firmware_version != UNKNOWN_FIRMWARE_VERSION {
            let [major, minor, patch] = device.firmware_version;
            format!("{major}.{minor}.{patch}")
        } else {
            "Not available".into()
        };
        facts.push(("Firmware", fact(firmware)));
        facts
    }

    /// What keeps it from working, and its firmware update.
    pub(super) fn notices(&self, p: &Palette, cx: &Context<'_, Self>) -> Vec<AnyElement> {
        let device = &self.device;
        let mut notices = Vec::new();
        if let Some(message) =
            gate_message(device.gate).filter(|_| device.gate != DeviceGate::UpdateRequired)
        {
            notices.push(ui::alert(AlertKind::Warning, p, message).into_any_element());
        }
        if device.gate == DeviceGate::NoUsbPermission {
            let guide = linux_guide_button("linux-guide", p);
            notices.push(div().flex().child(guide).into_any_element());
        }
        let manifest = self.manifest.read(cx).manifest.clone();
        notices.push(device_firmware_update(
            device,
            manifest.as_ref(),
            &self.manager,
            self.hub.read(cx).service(),
            p,
        ));
        notices
    }

    /// A tracker that needs an update or a permission first has nothing to change.
    pub(super) fn has_settings(&self) -> bool {
        self.device.gate == DeviceGate::None
    }

    /// A row for each setting. The two buttons change the sight offset and the shot lookback.
    pub(super) fn settings(
        &self,
        changes: [Button; 2],
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Vec<AnyElement> {
        let device = &self.device;
        if !self.has_settings() {
            return Vec::new();
        }
        let mut rows = if device.availability.camera_settings == Availability::Unavailable {
            let note = "This firmware doesn't support changing camera settings in this app.";
            vec![ui::row(p, "Exposure", Some(note.into()), div()).into_any_element()]
        } else {
            self.sensor_settings
                .update(cx, |settings, cx| settings.exposure(p, cx))
        };
        if device.dfu != DfuMode::Application || device.control {
            let preview = self.image_viewer.update(cx, |viewer, cx| viewer.row(p, cx));
            rows.extend(preview.map(gpui::IntoElement::into_any_element));
        }
        if let Some(mount) = &self.mount {
            rows.extend(mount.read(cx).rows(changes, p));
        }
        let (label, glyph) = if self.advanced_open {
            ("Hide details", Icon::Back)
        } else {
            ("Show details", Icon::Forward)
        };
        let toggle = button("advanced-settings", label, ButtonKind::Secondary, p)
            .small()
            .icon_only(glyph)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_advanced(cx)));
        let note = "Camera, shot detection and pairings";
        rows.push(ui::row(p, "Details", Some(note.into()), toggle).into_any_element());
        rows
    }

    /// The screens it uses, how it sees and detects shots, and what it is paired with.
    pub(super) fn details(
        &self,
        screens: Option<Div>,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Vec<AnyElement> {
        let device = &self.device;
        if !self.advanced_open || !self.has_settings() {
            return Vec::new();
        }
        let mut parts: Vec<AnyElement> = screens
            .map(gpui::IntoElement::into_any_element)
            .into_iter()
            .collect();
        if device.availability.camera_settings != Availability::Unavailable {
            parts.push(self.sensor_settings.clone().into_any_element());
        }
        let mut pairing = ui::card(p).child(ui::card_title(p, "Pairings"));
        if let Some(bonds) = &self.bonds {
            let (forget_all, status) = self.forget.update(cx, |forget, cx| {
                (forget.button(p, cx), forget.status().to_owned())
            });
            pairing = pairing
                .child(bonds.clone())
                .children(bonds.read(cx).offers_forget_all().then_some(forget_all))
                .children(
                    (!status.is_empty())
                        .then(|| div().text_sm().text_color(p.fg_muted).child(status)),
                );
        }
        let address = format!("Address: {}", format_address(device.uuid));
        parts.push(
            pairing
                .child(div().text_sm().text_color(p.fg_muted).child(address))
                .into_any_element(),
        );
        parts
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui::test::TestWindowExt as _;
    use odyssey_hub_common::device::{EventsTransport, Transport};

    use super::*;
    use crate::hub::HubHandle;
    use crate::views::DevicesView;
    use crate::views::devices::DevicesLink;

    const TRACKER: [u8; 6] = [7; 6];

    /// Through a dongle there is no link for what needs a cable, and a name doesn't need one.
    #[gpui::test]
    fn a_tracker_can_be_named_over_every_connection(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let over_dongle = Device {
            transport: Transport::UsbMux,
            control: false,
            events_transport: EventsTransport::Bluetooth,
            ..crate::test_app::tracker(TRACKER)
        };
        for device in [crate::test_app::tracker(TRACKER), over_dongle] {
            let hub = cx.update(|cx| cx.global::<HubHandle>().0.clone());
            hub.update(cx, |hub, _| hub.devices = vec![device.clone()]);
            let window = cx.add_window(|window, cx| {
                DevicesView::new(Some(DevicesLink::Tracker(TRACKER)), window, cx)
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click("rename", cx);
                window.render_frame(cx);
                window.input("Left", cx);
                window.render_frame(cx);
                assert!(window.try_find("save-name").is_some(), "{device:?}");
            })
            .expect("test window open");
            let typed = window
                .update(cx, |view, _, cx| {
                    let row = view.rows[&TRACKER].read(cx);
                    row.name_input.read(cx).value()
                })
                .expect("test window open");
            assert_eq!(typed, "Left", "{device:?}");
        }
    }
}
