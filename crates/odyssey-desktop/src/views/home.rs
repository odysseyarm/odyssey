//! The Setup page: the display, tracker and aim cards, and the connected devices with their
//! details.
//!
//! It shares the display and tracker selection with the other pages through the workspace.

mod app_update_notice;
mod connected_device_row;
mod connected_devices;
mod connections;
mod firmware_state;
mod offline_notice;
mod screen_actions;
mod screen_groups;
mod usb_diagnostics;

use std::collections::{HashMap, HashSet};

use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window,
};
use odyssey_hub_common::accessory::AccessoryRadio;

use self::app_update_notice::AppUpdateModel;
use self::connected_device_row::ConnectedDeviceRow;
use self::firmware_state::FirmwareManifestModel;
use self::offline_notice::offline_notice;
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::components::page::page;
use crate::components::screen_picker::{MonitorSelection, ScreenPicker};
use crate::hub::{Hub, HubHandle};
use crate::theme;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Where the page asks the shell to go.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HomeEvent {
    OpenPairing,
    OpenDevices,
    OpenAccessories,
    BackToSetup,
}

impl EventEmitter<HomeEvent> for HomeView {}

pub(crate) struct HomeView {
    devices_only: bool,
    workspace: Entity<Workspace>,
    hub: Entity<Hub>,
    manager: FirmwareUpdateManager,
    manifest: Entity<FirmwareManifestModel>,
    app_update: Entity<AppUpdateModel>,
    /// One row per connected device on the Devices page, kept across renders so
    /// each row's text field and settings panels keep their state.
    rows: HashMap<[u8; 6], Entity<ConnectedDeviceRow>>,
    selection: Entity<MonitorSelection>,
    picker: Entity<ScreenPicker>,
    screen_groups: Option<Entity<screen_groups::ScreenGroups>>,
    usb_diagnostics: Option<Entity<usb_diagnostics::UsbDiagnostics>>,
    correction_details_open: bool,
    confirming_restore: Option<(u8, u64)>,
    /// Connections on the Devices page whose details are open.
    expanded_connections: HashSet<AccessoryRadio>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        Self::with_mode(false, window, cx)
    }

    pub(crate) fn devices(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_mode(true, window, cx)
    }

    fn with_mode(devices_only: bool, window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let (manager, ticker) = FirmwareUpdateManager::global(cx);
        let manifest = cx.new(FirmwareManifestModel::new);
        let app_update = cx.new(AppUpdateModel::new);
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let selection = workspace.read(cx).monitors.clone();
        let picker = cx.new(|cx| {
            ScreenPicker::new(
                selection.clone(),
                |p| crate::components::ui::card_title(p, "1. Choose a display"),
                cx,
            )
        });

        let subscriptions = vec![
            cx.observe_in(&hub, window, |this, _, window, cx| {
                this.sync_rows(window, cx);
            }),
            cx.observe(&ticker, |_, _, cx| cx.notify()),
            cx.observe(&manifest, |_, _, cx| cx.notify()),
            cx.observe(&app_update, |_, _, cx| cx.notify()),
            cx.observe(&selection, |this, _, cx| {
                this.correction_details_open = false;
                this.confirming_restore = None;
                cx.notify();
            }),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            devices_only,
            workspace: workspace.clone(),
            hub: hub.clone(),
            manager,
            manifest,
            app_update,
            rows: HashMap::new(),
            selection,
            picker,
            screen_groups: (!devices_only).then(|| {
                cx.new(|cx| {
                    screen_groups::ScreenGroups::new(hub.clone(), workspace.clone(), window, cx)
                })
            }),
            usb_diagnostics: None,
            correction_details_open: false,
            confirming_restore: None,
            expanded_connections: HashSet::new(),
            _subscriptions: subscriptions,
        };
        this.sync_rows(window, cx);
        this
    }

    /// On the Devices page, creates rows for new devices, drops rows of vanished
    /// ones and hands every row its latest device. Setup shows no rows.
    fn sync_rows(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        cx.notify();
        if !self.devices_only {
            return;
        }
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
            self.rows.insert(uuid, row);
        }
    }
}

impl Render for HomeView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::palette(cx);
        let mut children = Vec::new();
        children.extend(offline_notice(p));
        if self.devices_only {
            children.push(
                crate::components::ui::button(
                    "back-setup",
                    "Back to Setup",
                    crate::components::ui::ButtonKind::Ghost,
                    p,
                )
                .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::BackToSetup)))
                .into_any_element(),
            );
            children.push(self.usb_diagnostics_panel(cx));
            children.push(self.connections(p, cx));
            children.extend(self.dongle_updates(p, cx));
            children.push(self.connected_devices(p, cx));
            return page(
                "devices",
                672.0,
                p,
                "Devices",
                Some(
                    "Connections, firmware updates and settings for each tracker, dongle and marker board."
                        .into(),
                ),
                children,
            )
            .into_any_element();
        }
        children.extend(self.app_update.read(cx).notice(p));
        children.push(self.screen_actions(p, cx));
        children.extend(
            self.screen_groups
                .iter()
                .cloned()
                .map(IntoElement::into_any_element),
        );
        page(
            "home",
            1088.0,
            p,
            "Setup",
            Some("Choose where to aim and which tracker to use.".into()),
            children,
        )
        .into_any_element()
    }
}
