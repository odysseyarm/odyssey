//! The Devices page: connected trackers, the dongles and Bluetooth that reach them, pairing one
//! with the other, and their firmware.

mod changes;
mod connections;
mod device_row;
mod entry;
mod firmware_state;
mod pairing;
mod tracker_list;

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::component::input::InputState;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, ScrollHandle,
    Subscription, Window,
};
use odyssey_hub_common::accessory::AccessoryRadio;

use self::changes::Notice;
use self::device_row::ConnectedDeviceRow;
use self::entry::Filter;
use self::firmware_state::FirmwareManifestModel;
use self::pairing::PairingControls;
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::page::page;
use crate::components::sensor_settings::OpenScreens;
use crate::hub::{Hub, HubHandle};
use crate::screen_groups::ScreenGroups;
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
    /// The trackers that follow one screen group.
    Group(u32),
}

/// Where the page asks the shell to go.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DevicesEvent {
    Accessories,
    /// Screens, which holds the exposure of each screen group.
    Screens,
    /// The USB diagnostics in Settings, for a device that doesn't show up here.
    UsbDiagnostics,
}

impl EventEmitter<DevicesEvent> for DevicesView {}

pub(crate) struct DevicesView {
    hub: Entity<Hub>,
    manager: FirmwareUpdateManager,
    manifest: Entity<FirmwareManifestModel>,
    groups: Entity<ScreenGroups>,
    search: Entity<InputState>,
    filter: Filter,
    /// The device whose settings show beside the list.
    open: Option<[u8; 6]>,
    /// The devices a change to several applies to.
    ticked: BTreeSet<[u8; 6]>,
    /// Trackers are changing their group or exposure.
    changing: bool,
    notice: Option<Notice>,
    /// The settings of every connected device, kept across renders so their text fields and panels
    /// keep their state.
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
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let groups = cx.new(|cx| ScreenGroups::new(hub.clone(), workspace, cx));
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search by name, group, exposure or address")
        });
        let subscriptions = vec![
            cx.observe(&groups, |_, _, cx| cx.notify()),
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.observe_in(&hub, window, |this, _, window, cx| this.sync(window, cx)),
            cx.observe(&ticker, |_, _, cx| cx.notify()),
            cx.observe(&manifest, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            hub,
            manager,
            manifest,
            groups,
            search,
            filter: match link {
                Some(DevicesLink::Group(group)) => Filter::Group(group),
                _ => Filter::All,
            },
            open: None,
            ticked: BTreeSet::new(),
            changing: false,
            notice: None,
            rows: HashMap::new(),
            dongle_pairing: HashMap::new(),
            pairing: link == Some(DevicesLink::Pairing),
            expanded_connections: HashSet::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        if let Some(DevicesLink::Tracker(uuid)) = link
            && let Some(row) = this.rows.get(&uuid).cloned()
        {
            this.show_device(uuid, cx);
            row.update(cx, ConnectedDeviceRow::open_camera_settings);
        }
        this
    }

    /// Shows a device's settings, or hides them if they show.
    fn toggle_open(&mut self, uuid: [u8; 6], cx: &mut Context<'_, Self>) {
        if self.open == Some(uuid) {
            self.open = None;
            cx.notify();
        } else {
            self.show_device(uuid, cx);
        }
    }

    fn show_device(&mut self, uuid: [u8; 6], cx: &mut Context<'_, Self>) {
        if let Some(row) = self.rows.get(&uuid) {
            self.open = Some(uuid);
            row.update(cx, ConnectedDeviceRow::open);
        }
        cx.notify();
    }

    /// Creates rows for new devices, drops rows of vanished ones and hands every row its latest
    /// device.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        cx.notify();
        self.sync_dongle_pairing(cx);
        let devices = self.hub.read(cx).devices.clone();
        let had_none = self.rows.is_empty();
        self.rows
            .retain(|uuid, _| devices.iter().any(|device| &device.uuid == uuid));
        self.ticked.retain(|uuid| self.rows.contains_key(uuid));
        // An open device that comes back is a new row, and shows its settings again.
        let reopen = self.open.filter(|uuid| !self.rows.contains_key(uuid));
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
            self.rows.insert(uuid, row.clone());
            if reopen == Some(uuid) {
                row.update(cx, ConnectedDeviceRow::open);
            }
        }
        // The only device needs no choosing.
        if had_none
            && self.open.is_none()
            && self.rows.len() == 1
            && let Some(uuid) = self.rows.keys().next().copied()
        {
            self.show_device(uuid, cx);
        }
    }
}

impl Render for DevicesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::palette(cx);
        let mut children = Vec::new();
        if self.pairing {
            children.push(self.pairing_card(p, cx));
        }
        children.push(self.connected_devices(window, p, cx));
        children.push(self.connections(p, cx));
        children.extend(self.updates_unavailable(p, cx));
        page(
            "devices",
            1240.0,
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
