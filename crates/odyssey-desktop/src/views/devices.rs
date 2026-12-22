//! The Devices page: connected trackers, the dongles and Bluetooth that reach them, pairing one
//! with the other, and their firmware.

mod connected_devices;
mod connections;
mod device_row;
mod firmware_state;
mod pairing;

use std::collections::{HashMap, HashSet};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, ScrollHandle,
    StatefulInteractiveElement as _, Subscription, Window,
};
use odyssey_hub_common::accessory::AccessoryRadio;

use self::device_row::ConnectedDeviceRow;
use self::firmware_state::FirmwareManifestModel;
use self::pairing::PairingControls;
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::page::page;
use crate::components::sensor_settings::OpenScreens;
use crate::hub::{Hub, HubHandle};
use crate::theme;
use crate::workspace::WorkspaceHandle;

/// The font of ids and addresses.
const MONO_FONT: &str = if cfg!(windows) {
    "Consolas"
} else {
    "monospace"
};

/// A part of the page that another page links to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DevicesLink {
    /// The pairing steps.
    Pairing,
    /// One tracker's camera and shot detection settings.
    Tracker([u8; 6]),
}

/// Where the page asks the shell to go.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DevicesEvent {
    Accessories,
    /// Screens, which chooses where the selected tracker's exposure comes from.
    Screens,
    /// The USB diagnostics in Settings, for a device that doesn't show up here.
    UsbDiagnostics,
}

impl EventEmitter<DevicesEvent> for DevicesView {}

pub(crate) struct DevicesView {
    hub: Entity<Hub>,
    manager: FirmwareUpdateManager,
    manifest: Entity<FirmwareManifestModel>,
    /// One row per connected device, kept across renders so each row's text field and settings
    /// panels keep their state.
    rows: HashMap<[u8; 6], Entity<ConnectedDeviceRow>>,
    dongle_pairing: HashMap<String, Entity<PairingControls>>,
    /// The pairing steps are open.
    pairing: bool,
    /// Connections whose details are open.
    expanded_connections: HashSet<AccessoryRadio>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl DevicesView {
    /// `link` is the part of the page another page linked to.
    pub(crate) fn new(
        link: Option<DevicesLink>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let (manager, ticker) = FirmwareUpdateManager::global(cx);
        let manifest = cx.new(FirmwareManifestModel::new);
        let subscriptions = vec![
            cx.observe_in(&hub, window, |this, _, window, cx| this.sync(window, cx)),
            cx.observe(&ticker, |_, _, cx| cx.notify()),
            cx.observe(&manifest, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            hub,
            manager,
            manifest,
            rows: HashMap::new(),
            dongle_pairing: HashMap::new(),
            pairing: link == Some(DevicesLink::Pairing),
            expanded_connections: HashSet::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        if let Some(DevicesLink::Tracker(uuid)) = link
            && let Some(row) = this.rows.get(&uuid)
        {
            row.update(cx, ConnectedDeviceRow::open_camera_settings);
        }
        this
    }

    /// Creates rows for new devices, drops rows of vanished ones and hands every row its latest
    /// device.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        cx.notify();
        self.sync_dongle_pairing(cx);
        let devices = self.hub.read(cx).devices.clone();
        self.rows
            .retain(|uuid, _| devices.iter().any(|device| &device.uuid == uuid));
        for device in devices {
            if let Some(row) = self.rows.get(&device.uuid) {
                row.update(cx, |row, cx| row.set_device(device, cx));
                continue;
            }
            let uuid = device.uuid;
            let (hub, manifest, manager) = (
                self.hub.clone(),
                self.manifest.clone(),
                self.manager.clone(),
            );
            let row =
                cx.new(|cx| ConnectedDeviceRow::new(device, hub, manifest, manager, window, cx));
            // The pairing steps show the row's pairing too.
            cx.observe(&row, |_, _, cx| cx.notify()).detach();
            cx.subscribe(&row, move |_, _, _: &OpenScreens, cx| {
                let workspace = cx.global::<WorkspaceHandle>().0.clone();
                workspace.update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                cx.emit(DevicesEvent::Screens);
            })
            .detach();
            self.rows.insert(uuid, row);
        }
    }
}

impl Render for DevicesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::palette(cx);
        let mut children = Vec::new();
        if self.pairing {
            children.push(self.pairing_card(p, cx));
        }
        children.push(self.connected_devices(p, cx));
        children.push(self.connections(p, cx));
        children.extend(self.updates_unavailable(p, cx));
        page(
            "devices",
            672.0,
            p,
            "Devices",
            Some(
                "Your trackers and the dongles they connect through. Pair, update and set them up here."
                    .into(),
            ),
            children,
        )
        .track_scroll(&self.scroll)
        .into_any_element()
    }
}
