//! The Screens page: every calibrated screen, alone or grouped, with the trackers on it, the exposure
//! they share, and the calibrations it had before.

mod exposure;
mod group_card;
mod group_editor;
mod history;
mod trackers;

use std::collections::HashSet;

use exposure::CurrentExposure;
use gpui::component::input::InputState;
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollAnchor, ScrollHandle, Stateful,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use group_editor::{GroupEditor, groupable};
use odyssey_common::MarkerPower;
use odyssey_hub_common::accessory::AccessoryType;

use crate::components::page::page;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::hub::{Hub, HubHandle};
use crate::screen_groups::{Changed, ScreenGroups, screens_of};
use crate::theme::{Palette, palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::views::moves::done_notice;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Where the page asks the shell to go.
#[derive(Clone, Copy)]
pub(crate) enum ScreensEvent {
    /// Setup, where screens are calibrated and trackers chosen.
    Setup,
    /// The trackers on Devices, or only the ones in a group.
    Devices(Option<u32>),
    /// A tracker's settings on Devices, which choose where its exposure comes from.
    Tracker([u8; 6]),
}

impl EventEmitter<ScreensEvent> for ScreensView {}

pub(crate) struct ScreensView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    groups: Entity<ScreenGroups>,
    editor: Option<GroupEditor>,
    /// The group whose screens are being checked, from the button until the page closes. The camera
    /// confirms screens all the time, but the person only needs the steps while they try it.
    checking: Option<u32>,
    /// The group whose exposure is being edited.
    editing_exposure: Option<u32>,
    current: CurrentExposure,
    /// A save was tried with a bad value, so the fields show what to fix.
    save_tried: bool,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    open_histories: HashSet<u8>,
    /// The screen another page linked to. The page scrolls to it once it is listed.
    linked: Option<u8>,
    linked_row: ScrollAnchor,
    scroll: ScrollHandle,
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
                this.close_forms();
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
            editor: None,
            checking: None,
            editing_exposure: None,
            current: CurrentExposure::default(),
            save_tried: false,
            exposure: cx.new(|cx| InputState::new(window, cx)),
            gain: cx.new(|cx| InputState::new(window, cx)),
            open_histories: linked.into_iter().collect(),
            linked,
            linked_row: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            _subscriptions: subscriptions,
        }
    }

    /// One form is open at a time, so its error and its buttons can't be taken for another's.
    fn close_forms(&mut self) {
        self.editor = None;
        self.editing_exposure = None;
        self.save_tried = false;
    }

    fn form_open(&self) -> bool {
        self.editor.is_some() || self.editing_exposure.is_some()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.close_forms();
        self.groups.update(cx, ScreenGroups::clear_error);
        cx.notify();
    }

    /// A screen's name over its display and `details`. They wrap in their own column, so the row's
    /// buttons stay beside the name. `titled` leaves out a name that the card has already.
    fn screen_title(
        &self,
        id: u8,
        titled: bool,
        details: impl IntoIterator<Item = Div>,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let display = match self.workspace.read(cx).display_of_screen(id, cx) {
            Some((index, _)) => Some(format!("Display {}", index + 1)),
            None => titled.then(|| "No connected display".to_owned()),
        };
        let name = (!titled).then(|| screen_label(id));
        div().flex_1().min_w_0().children(name).child(
            div()
                .flex()
                .flex_wrap()
                .gap_x_2()
                .text_xs()
                .text_color(p.fg_muted)
                .children(display.map(|display| div().child(display)))
                .children(details),
        )
    }

    /// The marker boards that light a screen, by name.
    fn marker_boards(&self, id: u8, cx: &Context<Self>) -> Option<String> {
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

    /// The first group a screen is in, which shows its calibration history.
    fn home_group(&self, id: u8, cx: &Context<Self>) -> Option<u32> {
        self.groups.read(cx).group_with(id).map(|group| group.id)
    }

    /// A screen with its display, its marker board, `status` and its earlier calibrations.
    fn screen_row(
        &self,
        id: u8,
        titled: bool,
        status: Option<Div>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(("calibrated-screen", usize::from(id)))
            .anchor_scroll((self.linked == Some(id)).then(|| self.linked_row.clone()))
            .flex()
            .flex_col()
            .gap_2()
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        self.screen_title(id, titled, status, p, cx).children(
                            self.marker_boards(id, cx)
                                .map(|boards| div().text_color(p.fg_muted).child(boards)),
                        ),
                    )
                    .child(self.history_button(id, p, cx).flex_none()),
            )
            .children(self.restore_notice(id, p, cx))
            .children(self.history(id, p, cx))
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
                children.push(self.groups_section(&screens, p, cx).into_any_element());
                if !screens.is_empty() && self.linked.take().is_some() {
                    // The row's place is known once this frame is drawn.
                    self.linked_row.scroll_to(window, cx);
                    cx.on_next_frame(window, |_, _, cx| cx.notify());
                }
            }
        }
        page(
            "screens",
            1240.0,
            p,
            "Screens",
            Some(
                "Your calibrated screens, and which trackers are on each. A tracker aims only at the screen it is on, and stays there until you move it."
                    .into(),
            ),
            children,
        )
        .track_scroll(&self.scroll)
        .into_any_element()
    }
}

impl ScreensView {
    fn groups_section(
        &self,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let groups = self.groups.read(cx).groups().to_vec();
        let reply = self.groups.read(cx).tracker().cloned();
        let adding = self
            .editor
            .as_ref()
            .filter(|editor| editor.group().is_none());
        // An error belongs to the form that caused it, when one is open. A tracker that aims at no
        // screen has its reason at the top of the page.
        let at_top = reply
            .as_ref()
            .filter(|reply| reply.active_group.is_none())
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
            .map(|group| {
                // Forms and calibration pictures need more room than a card at rest.
                let wide = self.editing_exposure == Some(group.id)
                    || screens_of(group).into_iter().any(|id| {
                        self.open_histories.contains(&id)
                            && self.home_group(id, cx) == Some(group.id)
                    });
                self.group_card(group, reply.as_ref(), p, cx)
                    .flex_basis(px(if wide { 560. } else { 340. }))
                    .flex_grow(1.)
                    .max_w(px(620.))
                    .min_w_0()
            })
            .collect();
        let group_screens = (!groupable(screens, &groups).is_empty()).then(|| {
            button(
                "screen-group-add",
                "Group screens",
                ButtonKind::Secondary,
                p,
            )
            .small()
            .disabled(self.form_open() || self.groups.read(cx).pending())
            .on_click(cx.listener(|this, _, window, cx| {
                this.edit_group(None, window, cx);
            }))
        });
        let chosen = self.chosen_tracker(p, cx);
        let header = (chosen.is_some() || group_screens.is_some()).then(|| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().min_w_0().children(chosen))
                .children(group_screens)
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(header)
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .children(done.map(|done| ui::card(p).child(done)))
            .children(adding.map(|editor| self.group_form(editor, p, cx)))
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
