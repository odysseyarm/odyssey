//! The Devices page: connected trackers, the dongles and Bluetooth that reach them, pairing one
//! with the other, and their firmware.

mod changes;
mod connections;
mod device_row;
mod entry;
mod firmware_state;
mod mount;
mod pairing;
mod screen_choice;
mod tracker_list;

use std::collections::{BTreeSet, HashMap, HashSet};

use gpui::component::input::InputState;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, ScrollHandle,
    Subscription, Window,
};
use odyssey_hub_common::accessory::AccessoryRadio;
use odyssey_hub_common::config::ScreenGroupId;

use self::changes::Notice;
use self::device_row::ConnectedDeviceRow;
use self::entry::Filter;
use self::firmware_state::FirmwareManifestModel;
pub(crate) use self::pairing::PairingOffer;
use self::pairing::{Forget, Paired, PairingCard, PairingEvent, Picked};
use self::screen_choice::Draft;
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::page::page;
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
    /// Pairing a tracker with a dongle.
    Pairing,
    /// One tracker's settings.
    Tracker([u8; 6]),
    /// The trackers that follow one screen group.
    Group(ScreenGroupId),
}

/// Where the page asks the shell to go.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DevicesEvent {
    Accessories,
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
    /// Screens someone is choosing for a tracker.
    draft: Option<Draft>,
    /// The settings of every connected device, kept across renders so their text fields and panels
    /// keep their state.
    rows: HashMap<[u8; 6], Entity<ConnectedDeviceRow>>,
    /// The button of each dongle that forgets its tracker.
    forget: HashMap<String, Entity<Forget>>,
    /// Someone is pairing a tracker with a dongle.
    pairing: Option<Entity<PairingCard>>,
    offer: Entity<PairingOffer>,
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
            InputState::new(window, cx).placeholder("Search by name, screen, exposure or address")
        });
        let offer = PairingOffer::global(cx);
        let subscriptions = vec![
            cx.observe(&offer, |_, _, cx| cx.notify()),
            cx.subscribe(&offer, |this, _, tracker, cx| {
                this.reload_bonds(*tracker, cx);
            }),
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
            draft: None,
            rows: HashMap::new(),
            forget: HashMap::new(),
            pairing: None,
            offer,
            expanded_connections: HashSet::new(),
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        if link == Some(DevicesLink::Pairing) {
            this.open_pairing(None, cx);
        }
        if let Some(DevicesLink::Tracker(uuid)) = link
            && this.open != Some(uuid)
        {
            this.show_device(uuid, cx);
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
            self.draft = None;
            row.update(cx, ConnectedDeviceRow::open);
        }
        cx.notify();
    }

    /// Creates rows for new devices, drops rows of vanished ones and hands every row its latest
    /// device.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        cx.notify();
        self.sync_dongles(cx);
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
            cx.observe(&row, |_, _, cx| cx.notify()).detach();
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

impl DevicesView {
    /// Opens the pairing card at the top of the page. `dongle` is the one to pair.
    fn open_pairing(&mut self, dongle: Option<String>, cx: &mut Context<'_, Self>) {
        let picked = Picked {
            tracker: None,
            dongle,
        };
        let card = cx.new(|cx| PairingCard::new(self.hub.clone(), picked, cx));
        cx.subscribe(&card, |this, _, event, cx| match event {
            PairingEvent::Paired(tracker) => this.reload_bonds(*tracker, cx),
            PairingEvent::Closed => {
                this.pairing = None;
                this.offer.update(cx, PairingOffer::decline);
                cx.notify();
            }
        })
        .detach();
        self.pairing = Some(card);
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    /// A tracker has another pairing now.
    fn reload_bonds(&self, tracker: [u8; 6], cx: &mut Context<'_, Self>) {
        if let Some(row) = self.rows.get(&tracker) {
            row.update(cx, |row, cx| row.reload_bonds(cx));
        }
    }

    /// The card at the top of the page: the one somebody opened, or else the one Odyssey offers.
    fn pairing_card(&self, cx: &gpui::App) -> Option<Entity<PairingCard>> {
        self.pairing.clone().or_else(|| self.offer.read(cx).card())
    }

    /// Keeps the button of each dongle for as long as it is listed.
    fn sync_dongles(&mut self, cx: &mut Context<'_, Self>) {
        let ids: Vec<_> = self
            .hub
            .read(cx)
            .dongles
            .iter()
            .map(|dongle| dongle.id.clone())
            .collect();
        self.forget.retain(|id, _| ids.contains(id));
        for id in ids {
            if self.forget.contains_key(&id) {
                continue;
            }
            let hub = self.hub.clone();
            let forget = cx.new(|_| Forget::new(hub, Paired::Dongle(id.clone())));
            cx.observe(&forget, |_, _, cx| cx.notify()).detach();
            self.forget.insert(id, forget);
        }
    }
}

impl Render for DevicesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::palette(cx);
        let mut children = Vec::new();
        children.extend(self.pairing_card(cx).map(IntoElement::into_any_element));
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
