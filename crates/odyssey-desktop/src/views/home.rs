//! The Home page: what to do next in large, and the display and tracker in use below it.
//!
//! It shares the display and tracker selection with the other pages through the workspace.

mod next_step;
mod offline_notice;
mod screen_actions;
mod stage;
mod tiles;

use gpui::component::input::InputState;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window,
};

use self::offline_notice::offline_notice;
use crate::components::page::page;
use crate::components::screen_picker::{MonitorSelection, ScreenPicker};
use crate::hub::{Hub, HubHandle};
use crate::screen_groups::ScreenGroups;
use crate::theme;
use crate::views::app_update_notice::AppUpdateModel;
use crate::views::devices::PairingOffer;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Where the page asks the shell to go.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HomeEvent {
    /// Devices, with the pairing steps open.
    Pairing,
    Devices,
    /// One tracker's settings on Devices.
    Tracker([u8; 6]),
    Screens,
    Games,
}

/// What someone is choosing instead of doing the next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Changing {
    Display,
    Tracker,
}

impl EventEmitter<HomeEvent> for HomeView {}

pub(crate) struct HomeView {
    workspace: Entity<Workspace>,
    hub: Entity<Hub>,
    app_update: Entity<AppUpdateModel>,
    pairing_offer: Entity<PairingOffer>,
    selection: Entity<MonitorSelection>,
    picker: Entity<ScreenPicker>,
    screen_groups: Entity<ScreenGroups>,
    tracker_search: Entity<InputState>,
    changing: Option<Changing>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let app_update = cx.new(AppUpdateModel::new);
        let pairing_offer = PairingOffer::global(cx);
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let selection = workspace.read(cx).monitors.clone();
        let picker = cx.new(|cx| {
            ScreenPicker::new(
                selection.clone(),
                |p| crate::components::ui::card_title(p, "Choose a display"),
                cx,
            )
        });
        let screen_groups = cx.new(|cx| ScreenGroups::new(hub.clone(), workspace.clone(), cx));
        let tracker_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search by name or address"));
        let subscriptions = vec![
            cx.observe(&tracker_search, |_, _, cx| cx.notify()),
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&app_update, |_, _, cx| cx.notify()),
            cx.observe(&pairing_offer, |_, _, cx| cx.notify()),
            cx.observe(&selection, |_, _, cx| cx.notify()),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.observe(&screen_groups, |_, _, cx| cx.notify()),
        ];
        Self {
            workspace,
            hub,
            app_update,
            pairing_offer,
            selection,
            picker,
            screen_groups,
            tracker_search,
            changing: None,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let p = &theme::PALETTE;
        let mut children = Vec::new();
        children.extend(offline_notice(p));
        children.extend(self.app_update.read(cx).notice(p));
        let offer = self.pairing_offer.read(cx).card();
        children.extend(offer.map(IntoElement::into_any_element));
        let step = self.next_step(cx);
        children.push(self.stage(step, window.viewport_size().height, p, cx));
        children.push(self.tiles(step, p, cx));
        page("home", p, "Home", None, children).into_any_element()
    }
}
