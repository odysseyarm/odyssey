//! The Screens page: a picture of every calibrated screen, with the trackers under the one they aim
//! at. Those that a tracker can use at once are on one card. Its menu has the exposure they share and
//! the calibrations each screen had before.

mod aim;
mod exposure;
mod group_card;
mod history;
mod trackers;

use std::collections::HashSet;

use aim::Sights;
use exposure::CurrentExposure;
use gpui::component::input::InputState;
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, IntoElement,
    ParentElement as _, Render, ScrollAnchor, ScrollHandle, Styled as _, Subscription, Task,
    Window, div,
};
use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::AccessoryType;
use odyssey_hub_common::config::ScreenGroupId;

use crate::components::page::page;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::hub::{Hub, HubHandle};
use crate::screen_groups::{Changed, ScreenGroups};
use crate::theme::{Palette, palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::look_alikes::{look_alike_card, select_display, warning_mark};
use crate::views::moves::done_notice;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Where the page asks the shell to go.
#[derive(Clone, Copy)]
pub(crate) enum ScreensEvent {
    /// Setup, where screens are calibrated and trackers chosen.
    Setup,
    /// The trackers on Devices, or only the ones in a group.
    Devices(Option<ScreenGroupId>),
    /// A tracker's settings on Devices, which choose where its exposure comes from.
    Tracker([u8; 6]),
}

impl EventEmitter<ScreensEvent> for ScreensView {}

/// A part of a card that opens below its pictures, where it can be off the page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// The earlier calibrations of a screen.
    History(ScreenId),
    /// The exposure form of a group.
    Exposure(ScreenGroupId),
}

pub(crate) struct ScreensView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    groups: Entity<ScreenGroups>,
    /// Which screen each tracker is aiming at.
    sights: Sights,
    /// The group whose screens are being checked, from the button until the page closes. The camera
    /// confirms screens all the time, but the person only needs the steps while they try it.
    checking: Option<ScreenGroupId>,
    /// The group whose exposure is being edited.
    editing_exposure: Option<ScreenGroupId>,
    current: CurrentExposure,
    /// A save was tried with a bad value, so the fields show what to fix.
    save_tried: bool,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    open_histories: HashSet<ScreenId>,
    /// What was just opened, here or by a link from another page. The page scrolls to it once it is
    /// there.
    opened: Option<Part>,
    opened_at: ScrollAnchor,
    scroll: ScrollHandle,
    _aim: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl ScreensView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let groups = cx.new(|cx| ScreenGroups::new(hub.clone(), workspace.clone(), cx));
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.observe(&groups, |_, _, cx| cx.notify()),
            cx.subscribe(&groups, |this, _, _: &Changed, cx| {
                this.close_form();
                cx.notify();
            }),
        ];
        let scroll = ScrollHandle::new();
        let linked = workspace.update(cx, |workspace, _| {
            workspace.restored = None;
            workspace.show_history.take()
        });
        Self {
            hub,
            workspace,
            groups,
            sights: Sights::new(),
            checking: None,
            editing_exposure: None,
            current: CurrentExposure::default(),
            save_tried: false,
            exposure: cx.new(|cx| InputState::new(window, cx)),
            gain: cx.new(|cx| InputState::new(window, cx)),
            open_histories: linked.into_iter().collect(),
            opened: linked.map(Part::History),
            opened_at: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            _aim: aim::follow_aim(cx),
            _subscriptions: subscriptions,
        }
    }

    fn close_form(&mut self) {
        self.editing_exposure = None;
        self.save_tried = false;
        self.current = CurrentExposure::default();
    }

    fn form_open(&self) -> bool {
        self.editing_exposure.is_some()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.close_form();
        self.groups.update(cx, ScreenGroups::clear_error);
        cx.notify();
    }

    /// The warning on a screen that a tracker can't tell from another one.
    fn look_alike_mark(&self, id: ScreenId, p: &Palette, cx: &Context<Self>) -> Option<AnyElement> {
        let other = self.groups.read(cx).looks_like(id)?;
        let tip = format!(
            "Looks the same as {} to your trackers. A tracker can't use both until you move a marker.",
            screen_label(other)
        );
        Some(warning_mark(("looks-like", id.index()), tip, p))
    }

    /// One warning for each screen that needs a marker moved.
    fn look_alike_cards(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<Div> {
        let found = self.groups.read(cx).look_alikes().to_vec();
        let cards = found.iter().filter_map(|found| {
            let screen = found.screen;
            let again = button(
                ("look-alike-calibrate", screen.index()),
                format!("Calibrate {} again", screen_label(screen)),
                ButtonKind::Primary,
                p,
            )
            .on_click(cx.listener(move |_, _, _, cx| {
                select_display(screen, cx);
                cx.emit(ScreensEvent::Setup);
            }));
            look_alike_card(self.groups.read(cx), found, Some(again), p)
        });
        cards.collect()
    }

    /// The marker boards that light a screen, by name.
    fn marker_boards(&self, id: ScreenId, cx: &Context<Self>) -> Option<String> {
        let hub = self.hub.read(cx);
        let mut names: Vec<&str> = hub
            .accessories
            .values()
            .filter(|(info, _)| {
                info.ty == AccessoryType::MarkerControlBoard && info.screen_id == Some(id)
            })
            .map(|(info, _)| info.name.as_str())
            .collect();
        names.sort_unstable();
        (!names.is_empty()).then(|| format!("Marker board: {}", names.join(", ")))
    }

    /// Marks `part` as the place to scroll to when it was just opened.
    fn anchor(&self, part: Part) -> Option<ScrollAnchor> {
        (self.opened == Some(part)).then(|| self.opened_at.clone())
    }

    /// The first group a screen is in, which shows its calibration history.
    fn home_group(&self, id: ScreenId, cx: &Context<Self>) -> Option<ScreenGroupId> {
        self.groups.read(cx).group_with(id).map(|group| group.id)
    }
}

impl Render for ScreensView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let mut children: Vec<AnyElement> = Vec::new();
        if let Some(error) = &self.workspace.read(cx).calibration_error {
            children.push(
                ui::alert(AlertKind::Warning, p, div().child(error.clone())).into_any_element(),
            );
        }
        match self.groups.read(cx).screens() {
            None => children.push(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("Loading screens…")
                    .into_any_element(),
            ),
            Some(screens) if screens.is_empty() && self.groups.read(cx).groups().is_empty() => {
                children.push(
                    ui::card(p)
                        .gap_3()
                        .child(ui::card_title(p, "No calibrated screens yet"))
                        .child(div().text_sm().text_color(p.fg_muted).child(
                            "Choose a display in Setup and calibrate it. It then shows up here.",
                        ))
                        .child(
                            div().flex().child(
                                button("screens-calibrate", "Go to Setup", ButtonKind::Primary, p)
                                    .on_click(
                                        cx.listener(|_, _, _, cx| cx.emit(ScreensEvent::Setup)),
                                    ),
                            ),
                        )
                        .into_any_element(),
                );
            }
            Some(screens) => {
                children.extend(self.tracker_warnings(p, cx));
                let warnings = self.look_alike_cards(p, cx);
                children.extend(warnings.into_iter().map(IntoElement::into_any_element));
                children.push(self.groups_section(p, cx).into_any_element());
                if !screens.is_empty() && self.opened.take().is_some() {
                    // Its place is known once this frame is drawn.
                    self.opened_at.scroll_to(window, cx);
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
            }
        }
        page(
            "screens",
            1240.0,
            p,
            "Screens",
            Some("Aim a tracker at a screen and it lights up here.".into()),
            children,
        )
        .track_scroll(&self.scroll)
        .into_any_element()
    }
}

impl ScreensView {
    fn groups_section(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let groups = self.groups.read(cx).groups().to_vec();
        let reply = self.groups.read(cx).tracker().cloned();
        // An error belongs to the form that caused it, when one is open. A tracker that aims at no
        // screen has its reason at the top of the page.
        let at_top = reply
            .as_ref()
            .filter(|reply| reply.uses.is_none())
            .and_then(|reply| reply.apply_error.as_deref());
        let error = self
            .groups
            .read(cx)
            .error()
            .filter(|error| !self.form_open() && at_top != Some(*error))
            .map(ToOwned::to_owned);
        // What the last change did shows on its card, unless that is gone.
        let done = self
            .groups
            .read(cx)
            .done_at()
            .is_none()
            .then(|| done_notice(&self.groups, p, cx))
            .flatten();
        let cards: Vec<Div> = groups
            .iter()
            .map(|group| self.group_card(group, reply.as_ref(), p, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(self.checking.and_then(|_| self.chosen_tracker(p, cx)))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .children(done.map(|done| ui::card(p).child(done)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_3()
                    .children(cards),
            )
    }
}
