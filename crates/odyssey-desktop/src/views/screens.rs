//! The Screens page: the screen groups, which one the tracker uses, and every calibrated screen
//! with the calibrations it had before.

mod group_card;
mod group_editor;
mod history;

use std::collections::HashSet;

use gpui::component::input::InputState;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollAnchor, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};
use group_editor::GroupEditor;
use odyssey_common::MarkerPower;
use odyssey_hub_common::accessory::AccessoryType;
use odyssey_hub_server_interface::ExposureMode;

use crate::components::marker_power;
use crate::components::page::page;
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::hub::{Hub, HubHandle};
use crate::screen_groups::{Changed, ScreenGroups};
use crate::theme::{Palette, palette};
use crate::views::calibrate::automatic::screens::screen_label;
use crate::workspace::{Workspace, WorkspaceHandle};

/// The page asks the shell to open Setup, where screens are calibrated and trackers chosen.
pub(crate) struct OpenSetup;

impl EventEmitter<OpenSetup> for ScreensView {}

pub(crate) struct ScreensView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    groups: Entity<ScreenGroups>,
    editor: Option<GroupEditor>,
    /// The group whose exposure is being edited.
    editing_exposure: Option<u32>,
    /// A save was tried with a bad value, so the fields show what to fix.
    save_tried: bool,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    confirming_remove: Option<u32>,
    open_histories: HashSet<u8>,
    /// The screen another page linked to. The page scrolls to it once it is listed.
    linked: Option<u8>,
    linked_row: ScrollAnchor,
    scroll: ScrollHandle,
    confirming_restore: Option<(u8, u64)>,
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
        let linked = workspace.update(cx, |workspace, _| workspace.show_history.take());
        Self {
            hub,
            workspace,
            groups,
            editor: None,
            editing_exposure: None,
            save_tried: false,
            exposure: cx.new(|cx| InputState::new(window, cx)),
            gain: cx.new(|cx| InputState::new(window, cx)),
            confirming_remove: None,
            open_histories: linked.into_iter().collect(),
            linked,
            linked_row: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            confirming_restore: None,
            _subscriptions: subscriptions,
        }
    }

    /// One form is open at a time, so its error and its buttons can't be taken for another's.
    fn close_forms(&mut self) {
        self.editor = None;
        self.editing_exposure = None;
        self.save_tried = false;
        self.confirming_remove = None;
    }

    fn form_open(&self) -> bool {
        self.editor.is_some() || self.editing_exposure.is_some() || self.confirming_remove.is_some()
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.close_forms();
        self.groups.update(cx, ScreenGroups::clear_error);
        cx.notify();
    }

    /// `Screen 1 · Display 2`, or only the screen when its display isn't attached.
    fn screen_name(&self, id: u8, cx: &Context<Self>) -> String {
        let workspace = self.workspace.read(cx);
        let display = workspace
            .monitors
            .read(cx)
            .monitors()
            .iter()
            .position(|monitor| workspace.calibrations.get(&monitor.key) == Some(&id));
        match display {
            Some(index) => format!("{} · Display {}", screen_label(id), index + 1),
            None => screen_label(id),
        }
    }

    fn tracker_label(&self, cx: &Context<Self>) -> Option<String> {
        let uuid = self.workspace.read(cx).selected_device?;
        let hub = self.hub.read(cx);
        let device = hub.devices.iter().find(|device| device.uuid == uuid)?;
        Some(crate::views::device_label_in(device, &hub.devices))
    }

    /// Which tracker the page is about, and where its exposure comes from.
    fn tracker_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let card = ui::card(p).gap_3();
        let muted = |text: &'static str| div().text_sm().text_color(p.fg_muted).child(text);
        let groups = self.groups.read(cx);
        let failed = groups.tracker_failed();
        let pending = groups.pending();
        let Some((label, reply)) = self.tracker_label(cx).zip(groups.tracker().cloned()) else {
            if failed {
                return card
                    .child(ui::card_title(p, "Tracker"))
                    .child(muted("Couldn't read which group the tracker uses."))
                    .child(
                        div().flex().child(
                            button(
                                "screen-groups-reload",
                                "Try again",
                                ButtonKind::Secondary,
                                p,
                            )
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.groups.update(cx, ScreenGroups::retry);
                            })),
                        ),
                    );
            }
            return card
                .child(ui::card_title(p, "Tracker"))
                .child(muted(
                    "Connect and choose a tracker in Setup to pick the group it follows and set the exposure it uses.",
                ))
                .child(
                    div().flex().child(
                        button("screens-choose-tracker", "Go to Setup", ButtonKind::Secondary, p)
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenSetup))),
                    ),
                );
        };
        let in_use = reply
            .groups
            .iter()
            .find(|group| Some(group.id) == reply.active_group)
            .map_or_else(
                || "It isn't following a group.".to_owned(),
                |group| format!("It follows the screens in {}.", group.name),
            );
        let card = card
            .child(ui::card_title(p, label))
            .child(div().text_sm().text_color(p.fg_muted).child(in_use));
        if !reply.presets_supported {
            return card.when(reply.groups.len() > 1, |card| {
                card.child(ui::alert(
                    AlertKind::Warning,
                    p,
                    "This tracker can switch groups, but it keeps the same exposure for all of them. Check Devices for a firmware update. Until then, use the same marker wiring on every screen you want to track.",
                ))
            });
        }
        let mode = ExposureMode::try_from(reply.exposure_mode).unwrap_or(ExposureMode::Group);
        let busy = pending || self.form_open();
        let choice = |id: &'static str, label: &'static str, value: ExposureMode| {
            button(
                id,
                label,
                if mode == value {
                    ButtonKind::Selected
                } else {
                    ButtonKind::Secondary
                },
                p,
            )
            .small()
            .disabled(busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.groups
                    .update(cx, |groups, cx| groups.set_mode(value, cx));
            }))
        };
        card.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Exposure"))
                .child(choice("exposure-mode-group", "From group", ExposureMode::Group))
                .child(choice("exposure-mode-auto", "Auto", ExposureMode::Auto))
                .child(choice(
                    "exposure-mode-fixed",
                    "Tracker settings",
                    ExposureMode::Fixed,
                )),
        )
        .child(muted(match mode {
            ExposureMode::Group => {
                "The tracker uses the exposure and gain saved for the group it follows."
            }
            ExposureMode::Auto => "The tracker adjusts its own exposure and gain.",
            ExposureMode::Fixed => {
                "The tracker uses the exposure and gain from its settings on the Devices page, whichever group it follows."
            }
        }))
        .when(mode == ExposureMode::Auto, |card| {
            card.child(ui::experimental(p, "Auto exposure can make tracking stutter."))
        })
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

    /// Every calibrated screen, the groups it is in, its marker board, and its earlier
    /// calibrations.
    fn screens_card(
        &self,
        screens: &[(u8, MarkerPower)],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut card = ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "Calibrated screens"));
        for (index, (id, power)) in screens.iter().enumerate() {
            let names: Vec<&str> = self
                .groups
                .read(cx)
                .groups()
                .iter()
                .filter(|group| group.screen_ids.contains(&u32::from(*id)))
                .map(|group| group.name.as_str())
                .collect();
            let place = if names.is_empty() {
                div()
                    .text_color(p.warning_ink)
                    .child("Not in a group. Trackers don't follow this screen.")
            } else {
                div().child(format!(
                    "{} · {}",
                    marker_power::name(*power),
                    names.join(", ")
                ))
            };
            card = card.child(
                div()
                    .id(("calibrated-screen", usize::from(*id)))
                    .anchor_scroll((self.linked == Some(*id)).then(|| self.linked_row.clone()))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(p.line).pt_3()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .child(self.screen_name(*id, cx))
                                    .child(place.text_sm().when(!names.is_empty(), |place| {
                                        place.text_color(p.fg_muted)
                                    }))
                                    .children(self.marker_boards(*id, cx).map(|boards| {
                                        div().text_sm().text_color(p.fg_muted).child(boards)
                                    })),
                            )
                            .child(self.history_button(*id, p, cx)),
                    )
                    .children(self.history(*id, p, cx)),
            );
        }
        card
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
                            "Choose a display in Setup and calibrate it. Odyssey then puts it in a group here.",
                        ))
                        .child(
                            div().flex().child(
                                button("screens-calibrate", "Go to Setup", ButtonKind::Primary, p)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenSetup))),
                            ),
                        )
                        .into_any_element(),
                );
            }
            Some(screens) => {
                children.push(self.tracker_card(p, cx).into_any_element());
                children.push(self.groups_section(&screens, p, cx).into_any_element());
                if !screens.is_empty() {
                    children.push(self.screens_card(&screens, p, cx).into_any_element());
                    if self.linked.take().is_some() {
                        // The row's place is known once this frame is drawn.
                        self.linked_row.scroll_to(window, cx);
                        cx.on_next_frame(window, |_, _, cx| cx.notify());
                    }
                }
            }
        }
        page(
            "screens",
            880.0,
            p,
            "Screens",
            Some(
                "Sort your calibrated screens into groups. A tracker follows the screens of one group at a time."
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
        // An error belongs to the form that caused it, when one is open.
        let error = self
            .groups
            .read(cx)
            .error()
            .filter(|_| !self.form_open())
            .map(ToOwned::to_owned);
        let cards: Vec<Div> = groups
            .iter()
            .map(|group| {
                let wide = self.editing_exposure == Some(group.id);
                self.group_card(group, reply.as_ref(), screens, p, cx)
                    .flex_basis(px(if wide { 560. } else { 340. }))
                    .flex_grow(1.)
                    .min_w_0()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(ui::card_title(p, "Screen groups"))
                    .child(
                        button("screen-group-add", "Add group", ButtonKind::Secondary, p)
                            .small()
                            .disabled(self.form_open() || self.groups.read(cx).pending())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_group(None, window, cx);
                            })),
                    ),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Every screen in a group uses the same marker power, and shares one exposure and gain. A screen can be in more than one group.",
            ))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .children(adding.map(|editor| self.group_form(editor, screens, p, cx)))
            .child(div().flex().flex_wrap().items_start().gap_3().children(cards))
    }
}
