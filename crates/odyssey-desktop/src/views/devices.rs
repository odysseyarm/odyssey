//! The Devices page: trackers, dongles, marker boards and shot sensors, the settings of each, and
//! pairing a new one.

mod changes;
mod connections;
mod device_row;
mod entry;
mod firmware_state;
mod grid;
mod mount;
mod pairing;
mod screen_choice;
mod sheet;
mod tracker_list;
mod tracker_sheet;

use std::collections::{BTreeSet, HashMap};

use gpui::component::input::InputState;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    ScrollHandle, Styled as _, Subscription, Window, div,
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
pub(super) use self::sheet::{Sheet, fact};
use super::accessories::AccessoriesView;
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::page::framed;
use crate::components::ui::{self, ButtonKind, button};
use crate::components::wizard::Icon;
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
    /// The USB diagnostics in Settings, for a device that doesn't show up here.
    UsbDiagnostics,
}

/// What shows instead of all devices.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Open {
    /// Pairing something new.
    Add,
    Tracker([u8; 6]),
    /// A dongle, or this computer's Bluetooth.
    Connection(AccessoryRadio),
    Accessory([u8; 6]),
}

impl EventEmitter<DevicesEvent> for DevicesView {}

pub(crate) struct DevicesView {
    hub: Entity<Hub>,
    manager: FirmwareUpdateManager,
    manifest: Entity<FirmwareManifestModel>,
    groups: Entity<ScreenGroups>,
    search: Entity<InputState>,
    filter: Filter,
    open: Option<Open>,
    /// Whether the trackers show as a table. `None` until somebody chose.
    list: Option<bool>,
    accessories: Entity<AccessoriesView>,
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
        let accessories = cx.new(AccessoriesView::new);
        let subscriptions = vec![
            cx.observe(&offer, |_, _, cx| cx.notify()),
            cx.subscribe(&offer, |this, _, tracker, cx| {
                this.reload_bonds(*tracker, cx);
            }),
            cx.observe(&groups, |_, _, cx| cx.notify()),
            cx.observe(&accessories, |_, _, cx| cx.notify()),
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
            list: matches!(link, Some(DevicesLink::Group(_))).then_some(true),
            accessories,
            ticked: BTreeSet::new(),
            changing: false,
            notice: None,
            draft: None,
            rows: HashMap::new(),
            forget: HashMap::new(),
            pairing: None,
            offer,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.sync(window, cx);
        if link == Some(DevicesLink::Pairing) {
            this.open_pairing(None, cx);
        }
        if let Some(DevicesLink::Tracker(uuid)) = link {
            this.show(Open::Tracker(uuid), cx);
        }
        this
    }

    fn show(&mut self, open: Open, cx: &mut Context<'_, Self>) {
        if let Open::Tracker(uuid) = open
            && let Some(row) = self.rows.get(&uuid)
        {
            self.draft = None;
            row.update(cx, ConnectedDeviceRow::open);
        }
        self.open = Some(open);
        self.scroll.set_offset(gpui::Point::default());
        cx.notify();
    }

    /// Goes back to all devices.
    fn close(&mut self, cx: &mut Context<'_, Self>) {
        self.open = None;
        self.pairing = None;
        cx.notify();
    }

    /// Creates rows for new devices, drops rows of vanished ones and hands every row its latest
    /// device.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        cx.notify();
        self.sync_dongles(cx);
        let devices = self.hub.read(cx).devices.clone();
        self.rows
            .retain(|uuid, _| devices.iter().any(|device| &device.uuid == uuid));
        self.ticked.retain(|uuid| self.rows.contains_key(uuid));
        // An open device that comes back is a new row, and shows its settings again.
        let reopen = match self.open {
            Some(Open::Tracker(uuid)) if !self.rows.contains_key(&uuid) => Some(uuid),
            _ => None,
        };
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
    }
}

impl DevicesView {
    /// Opens the page that pairs something new. `dongle` is the one to pair.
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
                this.open.take_if(|open| *open == Open::Add);
                this.offer.update(cx, PairingOffer::decline);
                cx.notify();
            }
        })
        .detach();
        self.pairing = Some(card);
        self.show(Open::Add, cx);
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
        let p = &theme::PALETTE;
        self.accessories
            .update(cx, |accessories, cx| accessories.prepare(window, cx));
        let problems = self
            .accessories
            .update(cx, |accessories, cx| accessories.problems(p, cx));
        if let Some((header, content)) = self.open_page(window, p, cx) {
            let content = problems.into_iter().chain(content);
            return framed("devices", ui::page_body(p, header, content))
                .track_scroll(&self.scroll)
                .into_any_element();
        }
        let mut children = Vec::new();
        children.extend(self.pairing_card(cx).map(IntoElement::into_any_element));
        children.extend(problems);
        children.extend(self.all_devices(window, p, cx));
        children.extend(self.updates_unavailable(p, cx));
        let actions = self.header_actions(p, cx);
        let content = ui::page_with(p, "Devices", None, Some(actions), children);
        framed("devices", content)
            .track_scroll(&self.scroll)
            .into_any_element()
    }
}

impl DevicesView {
    /// How the trackers show, and the button that pairs a new device.
    fn header_actions(&self, p: &theme::Palette, cx: &mut Context<'_, Self>) -> gpui::AnyElement {
        let as_list = self.lists_trackers(cx);
        let views = (self.hub.read(cx).devices.len() > 1).then(|| {
            let options = [("Pictures", false), ("List", true)].map(|(label, list)| {
                button(label, label, ButtonKind::choice(as_list == list), p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.list = Some(list);
                        cx.notify();
                    },
                ))
            });
            ui::choices(p, options)
        });
        div()
            .flex()
            .items_center()
            .gap_3()
            .children(views)
            .child(
                button("add-device", "Add a device", ButtonKind::Primary, p)
                    .icon(Icon::Plus)
                    .on_click(cx.listener(|this, _, _, cx| this.open_pairing(None, cx))),
            )
            .into_any_element()
    }
}
