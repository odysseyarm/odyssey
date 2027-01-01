//! The cards that choose the display and the tracker, with what goes with each.

use gpui::component::input::Input;
use gpui::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement as _, ParentElement as _, Rgba,
    Role, SharedString, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Toggled,
    div, px,
};
use odyssey_common::ScreenId;
use odyssey_hub_common::device::{Availability, Device};

use super::next_step::TrackerStatus;
use super::{HomeEvent, HomeView};
use crate::components::scroll::{KeyStop, scroll_area};
use crate::components::sensor_settings::override_badge;
use crate::components::ui::{self, AlertKind, Button, ButtonKind, button};
use crate::theme::{Palette, RADIUS};
use crate::views::calibrate::automatic::screens::{history_summary, screen_label};
use crate::views::device_label::{FEW_TRACKERS, other_trackers, transport_name};
use crate::views::look_alikes::{LOOK_ALIKE_REASON, warning_mark};
use crate::workspace::{Unlinked, Workspace};

/// Shows about five trackers, and part of the next one.
const TRACKER_LIST_HEIGHT: f32 = 250.;

fn color(status: TrackerStatus, p: &Palette) -> Rgba {
    match status {
        TrackerStatus::Ready => p.success,
        TrackerStatus::NoEvents
        | TrackerStatus::NeedsAttention
        | TrackerStatus::Refused
        | TrackerStatus::DongleOutdated => p.warning,
        TrackerStatus::Offline | TrackerStatus::Unknown => p.fg_faint,
    }
}

/// A coloured dot with the text that says the same thing in words.
fn status(color: Rgba, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_sm()
        .child(div().flex_shrink_0().size_2().rounded_full().bg(color))
        .child(div().min_w_0().child(text.into()))
}

/// A card's closing row: its status on the left, its action on the right.
fn status_and_action(status: Div, action: Button) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_3()
        .child(status.min_w_0().flex_1())
        .child(action)
}

const IF_AIM_IS_OFF: &str = "If your aim is off, calibrate this display.";

/// The chosen display and the calibration of screen `id` have different shapes.
fn shape_warning(id: ScreenId, advice: &str, p: &Palette) -> Div {
    div().text_sm().text_color(p.warning_ink).child(format!(
        "{} was calibrated on a picture with a different shape from this display. {advice}",
        screen_label(id)
    ))
}

impl HomeView {
    /// The warning when trackers can't tell the selected display's `screen` from another one.
    fn look_alike_note(&self, screen: ScreenId, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let other = screen_label(self.screen_groups.read(cx).looks_like(screen)?);
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .text_sm()
                .text_color(p.warning_ink)
                .child(warning_mark("setup-look-alike", LOOK_ALIKE_REASON, p))
                .child(format!("Looks the same as {other} to your trackers."))
                .child(
                    button(
                        "setup-look-alike-fix",
                        "See how to fix it",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Screens))),
                ),
        )
    }

    pub(super) fn display_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.selection.read(cx).selected_display();
        let workspace = self.workspace.read(cx);
        let tracker = workspace.selected_device.and_then(|uuid| {
            self.hub
                .read(cx)
                .devices
                .iter()
                .find(|device| device.uuid == uuid)
        });
        let tracking_unavailable =
            tracker.is_some_and(|device| device.availability.tracking == Availability::Unavailable);
        let screen = selected
            .as_ref()
            .and_then(|key| workspace.calibrations.get(key));
        let history = screen.and_then(|id| workspace.corrections.get(id));
        let (color, calibration) = if workspace.calibration_loading {
            (p.fg_faint, "Checking calibration…".to_owned())
        } else if workspace.calibration_error.is_some() {
            (p.warning, "Couldn't read the saved calibration".to_owned())
        } else if let Some(id) = screen {
            (p.success, format!("Calibrated · {}", screen_label(*id)))
        } else if selected.is_some() {
            (p.warning, "This display isn't calibrated yet".to_owned())
        } else {
            (p.fg_faint, "Choose a display".to_owned())
        };
        let needs_calibration = selected.is_some()
            && screen.is_none()
            && !workspace.calibration_loading
            && workspace.calibration_error.is_none()
            && !tracking_unavailable;
        let mut card = ui::card(p).gap_4().child(self.picker.clone());
        card = match self.screen_question(p, tracking_unavailable, cx) {
            Some(question) => card.child(question),
            None => card
                .child(status_and_action(
                    status(color, calibration),
                    button(
                        "open-automatic-calibration",
                        "Calibrate",
                        if needs_calibration {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .disabled(selected.is_none() || tracking_unavailable)
                    .on_click(|_, _, cx| {
                        crate::views::calibrate::automatic::open(None, cx);
                    }),
                ))
                .children(screen.and_then(|screen| self.look_alike_note(*screen, p, cx)))
                .children(self.screen_links(p, cx)),
        };
        card = card.child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("Calibrate with your phone or a depth camera."),
        );
        if tracking_unavailable {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.warning_ink)
                    .child("Calibration needs marker data this app can read. Choose another tracker or check for updates in Devices."),
            );
        }
        if let Some(id) = screen
            .copied()
            .filter(|_| !workspace.calibration_loading && workspace.calibration_error.is_none())
        {
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .border_t_1()
                    .border_color(p.line)
                    .pt_3()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(history_summary(history.map_or(&[][..], Vec::as_slice)))
                    .child(
                        button(
                            "calibration-history",
                            "Calibration history",
                            ButtonKind::Ghost,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |workspace, _| workspace.show_history = Some(id));
                            cx.emit(HomeEvent::Screens);
                        })),
                    ),
            );
        }
        if let Some(error) = &workspace.calibration_error {
            card = card
                .child(ui::alert(AlertKind::Warning, p, div().child(error.clone())))
                .child(
                    button(
                        "retry-calibrations",
                        "Check again",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.workspace.update(cx, Workspace::refresh_calibrations);
                    })),
                );
        }
        card
    }

    /// Asks whether the selected display, which no screen is linked to, is one of the calibrated
    /// screens that have none. `None` when there is nothing to ask.
    fn screen_question(
        &self,
        p: &Palette,
        tracking_unavailable: bool,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let selected = self.selection.read(cx).selected_monitor()?;
        let workspace = self.workspace.read(cx);
        if workspace.calibration_loading
            || workspace.calibration_error.is_some()
            || workspace.calibrations.contains_key(&selected.id)
        {
            return None;
        }
        let unrecognized = "Odyssey doesn't recognize it. It may be on a different port, or it may be a different display.";
        let (heading, explanation, screens, reshaped) = match workspace.unlinked(selected, cx) {
            Unlinked::New => return None,
            Unlinked::Reshaped(id) => (
                "This display's shape changed".to_owned(),
                format!("You calibrated it as {}.", screen_label(id)),
                vec![id],
                true,
            ),
            Unlinked::Lost(screens) => {
                let heading = match screens[..] {
                    [id] => format!(
                        "Is this the display you calibrated as {}?",
                        screen_label(id)
                    ),
                    _ => "Is this a display you already calibrated?".to_owned(),
                };
                (heading, unrecognized.to_owned(), screens, false)
            }
        };
        let only = screens.len() == 1;
        let mut block = div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(status(p.warning, heading))
            .child(div().text_sm().text_color(p.fg_muted).child(explanation));
        for &id in &screens {
            if !workspace.shape_differs(id, &selected.key) {
                continue;
            }
            let advice = if reshaped {
                IF_AIM_IS_OFF
            } else {
                "It may be a different display."
            };
            block = block.child(shape_warning(id, advice, p));
        }
        let display = selected.id;
        let mut answers = div().flex().flex_wrap().items_center().gap_3();
        for id in screens {
            let screen = screen_label(id);
            let (label, kind) = if reshaped {
                (format!("Use {screen}"), ButtonKind::Primary)
            } else if only {
                (format!("Yes, use {screen}"), ButtonKind::Primary)
            } else {
                (screen, ButtonKind::Secondary)
            };
            answers = answers.child(
                button(
                    SharedString::from(format!("use-screen-{}", id.get())),
                    label,
                    kind,
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workspace
                        .update(cx, |workspace, cx| workspace.link_screen(display, id, cx));
                })),
            );
        }
        let calibrate = if reshaped {
            "Calibrate this display"
        } else {
            "No, calibrate this display"
        };
        answers = answers.child(
            button(
                "open-automatic-calibration",
                calibrate,
                ButtonKind::Secondary,
                p,
            )
            .disabled(tracking_unavailable)
            .on_click(|_, _, cx| {
                crate::views::calibrate::automatic::open(None, cx);
            }),
        );
        Some(block.child(answers))
    }

    /// Warns about a linked screen of another shape, and offers the other calibrated screens for
    /// the selected display.
    fn screen_links(&self, p: &Palette, cx: &Context<Self>) -> Option<Div> {
        let selected = self.selection.read(cx).selected_monitor()?;
        let (monitor, key) = (selected.id, selected.key.clone());
        let workspace = self.workspace.read(cx);
        if workspace.calibration_loading || workspace.calibration_error.is_some() {
            return None;
        }
        let linked = workspace.calibrations.get(&monitor).copied();
        let others: Vec<ScreenId> = workspace
            .saved_calibration_ids
            .iter()
            .copied()
            .filter(|id| Some(*id) != linked)
            .collect();
        let misshapen = linked.filter(|id| workspace.shape_differs(*id, &key));
        let done = workspace
            .linked
            .as_ref()
            .filter(|done| done.monitor == monitor && linked == Some(done.screen));
        if others.is_empty() && misshapen.is_none() && done.is_none() {
            return None;
        }
        let mut block = div().flex().flex_col().items_start().gap_2();
        if let Some(done) = done {
            let now = screen_label(done.screen);
            let said = match done.taken_from {
                Some(number) => {
                    format!("This display now uses {now}. Display {number} no longer does.")
                }
                None => format!("This display now uses {now}."),
            };
            block = block.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(div().min_w_0().text_sm().child(said))
                    .child(
                        button("undo-link", "Undo", ButtonKind::Secondary, p)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace.update(cx, Workspace::undo_link);
                            })),
                    ),
            );
        }
        if let Some(id) = misshapen {
            block = block.child(shape_warning(id, IF_AIM_IS_OFF, p));
        }
        if others.is_empty() {
            return Some(block);
        }
        let prompt = if linked.is_none() {
            "Or use a calibrated screen:"
        } else {
            "Use another calibrated screen:"
        };
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().text_sm().text_color(p.fg_muted).child(prompt));
        for id in others {
            row = row.child(
                button(
                    SharedString::from(format!("link-screen-{}", id.get())),
                    workspace.screen_name(id, cx),
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workspace
                        .update(cx, |workspace, cx| workspace.link_screen(monitor, id, cx));
                })),
            );
        }
        Some(block.child(row))
    }

    /// Every tracker the hub lists, plus the selected one when it has dropped
    /// off that list, so a missing tracker reads as offline instead of vanishing.
    pub(super) fn tracker_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.workspace.read(cx).selected_device;
        let hub = self.hub.read(cx);
        let hub_connected = hub.service.is_some();
        let selected_offline =
            selected.filter(|uuid| !hub.devices.iter().any(|device| device.uuid == *uuid));

        let mut card = ui::card(p)
            .gap_3()
            .child(ui::card_title(p, "Choose a tracker"));
        if hub.devices.is_empty() && selected_offline.is_none() {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child(if hub_connected {
                        "No trackers found. Connect a tracker to this computer using its USB cable, or select Pair tracker."
                    } else {
                        "Starting Odyssey…"
                    }),
            );
        } else {
            let row = |device: &Device| {
                let label = crate::views::device_label_in(device, &hub.devices);
                self.tracker_row(
                    device.uuid,
                    Some(device),
                    Some(label),
                    selected == Some(device.uuid),
                    p,
                    cx,
                )
            };
            let offline_row =
                selected_offline.map(|uuid| self.tracker_row(uuid, None, None, true, p, cx));
            card = if hub.devices.len() > FEW_TRACKERS {
                // The chosen one stays in view, and the rest scroll in their own space.
                let search = self.tracker_search.read(cx).value().to_string();
                let chosen = hub
                    .devices
                    .iter()
                    .find(|device| selected == Some(device.uuid))
                    .map(row)
                    .or(offline_row);
                let others = other_trackers(&hub.devices, selected, &search);
                let others: Vec<AnyElement> =
                    others.into_iter().map(|(_, device)| row(device)).collect();
                let none = others.is_empty().then(|| {
                    div()
                        .text_sm()
                        .text_color(p.fg_muted)
                        .child("No other tracker matches.")
                });
                card.children(chosen)
                    .child(Input::new(&self.tracker_search).cleanable(true))
                    .children(none)
                    .child(scroll_area(
                        "setup-trackers-scroll",
                        div().m(px(-ui::RING)),
                        div()
                            .id("setup-trackers")
                            .p(px(ui::RING))
                            .max_h(px(TRACKER_LIST_HEIGHT))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .children(others),
                    ))
            } else {
                card.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .children(hub.devices.iter().map(row))
                        .children(offline_row),
                )
            };
        }
        if selected_offline.is_some() && hub_connected {
            card = card.child(div().text_sm().text_color(p.warning_ink).child(
                "The selected tracker is offline. Turn it on or plug it in, or choose another tracker.",
            ));
        }
        let pair_next = hub_connected
            && hub.devices.is_empty()
            && self
                .selection
                .read(cx)
                .selected_display()
                .is_some_and(|key| self.workspace.read(cx).calibrations.contains_key(&key));
        card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .children(self.pairing_offer.read(cx).card().is_none().then(|| {
                    button(
                        "pair-tracker",
                        "Pair tracker",
                        if pair_next {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .small()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Pairing)))
                }))
                .child(
                    button("manage-devices", "Manage devices", ButtonKind::Ghost, p)
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(HomeEvent::Devices))),
                ),
        )
    }

    /// One selectable tracker. The radio mark and border say which tracker is
    /// selected; the dot and text say how it is connected.
    fn tracker_row(
        &self,
        uuid: [u8; 6],
        device: Option<&Device>,
        label: Option<String>,
        selected: bool,
        p: &Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let hub_connected = self.hub.read(cx).service.is_some();
        let tracker_status = TrackerStatus::of(device, hub_connected);
        let groups = self.screen_groups.read(cx);
        let place = groups
            .place_of(uuid)
            .map(|place| ui::badge(p, place.to_owned()));
        let custom_exposure = groups
            .exposure_override(uuid)
            .and_then(|mode| override_badge(p, mode));
        let label = label.unwrap_or_else(|| self.hub.read(cx).name_of(uuid));
        let state = match device {
            Some(device) if tracker_status != TrackerStatus::Unknown => format!(
                "{} · {}",
                transport_name(device.transport),
                tracker_status.label()
            ),
            _ => tracker_status.label().to_owned(),
        };
        let mut mark = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size_4()
            .rounded_full()
            .border_1()
            .border_color(if selected { p.accent } else { p.line_strong });
        if selected {
            mark = mark.child(div().size_2().rounded_full().bg(p.accent));
        }
        let hover = p.surface_hover;
        let id = gpui::ElementId::from((
            "select-tracker",
            uuid.iter()
                .fold(0_u64, |value, byte| (value << 8) | u64::from(*byte)),
        ));
        let mut row = div()
            .id(id.clone())
            .test_support()
            .role(Role::RadioButton)
            .aria_label(format!("{label}, {state}"))
            .aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded(px(RADIUS))
            .border_1()
            .border_color(if selected { p.accent } else { p.canvas })
            .bg(p.canvas)
            .focus_visible(|style| ui::focus_ring(style, p.surface, p))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.workspace
                    .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                this.changing = None;
                this.tracker_search
                    .update(cx, |search, cx| search.set_value("", window, cx));
            }))
            .child(mark)
            .child(
                // Without room beside the name, the badge goes under it.
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .gap_y_1()
                    .text_sm()
                    .text_color(p.fg)
                    .child(label)
                    .children(place)
                    .children(custom_exposure),
            )
            .child(
                status(color(tracker_status, p), state)
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(p.fg_muted),
            );
        if !selected {
            row = row.hover(move |style| style.bg(hover));
        }
        KeyStop { id, element: row }.into_any_element()
    }
}
