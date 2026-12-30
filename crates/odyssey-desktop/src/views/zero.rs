//! The zero window: a fullscreen target for aligning the selected tracker's aim with the screen.
//!
//! The target and the live aim share the window's full coordinate space, so both stay relative to
//! the screen.

mod device_controls;
mod device_state;
mod device_sync;
mod history;
mod readiness;
mod shot_delay_control;
mod target;
mod tracker_choice;
mod zeroing;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use device_controls::DeviceControls;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::InputState;
use gpui::{
    App, AppContext as _, Context, DisplayId, Entity, FocusHandle, Focusable as _, FontWeight,
    Global, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, WindowHandle,
    WindowKind, div, px,
};
use history::HistoryByDevice;
use odyssey_common::ScreenId;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::TrackingEvent;
use readiness::Readiness;

use crate::components::screen_picker::fullscreen_options;
use crate::components::scroll::scroll_area;
use crate::components::ui::{self, AlertKind, ButtonKind, alert, button};
use crate::components::wizard::Icon;
use crate::hub::{Hub, HubHandle};
use crate::theme::{self, PALETTE};
use crate::workspace::{Workspace, WorkspaceHandle};

/// Target and live aim use the same full-window coordinate space, not sidebar bounds.
const ZERO_TARGET: nalgebra::Vector2<f32> = nalgebra::Vector2::new(0.5, 0.5);
const SIDEBAR_WIDTH: f32 = 360.0;
const TRACKING_MAX_AGE: Duration = Duration::from_millis(500);
/// How long the tracker may take to answer a command.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

type Controls = HashMap<[u8; 6], Entity<DeviceControls>>;

/// The one Zero window of the app.
enum ZeroWindow {
    /// The controls stay for the next window, because the hub keeps a zero that isn't saved.
    Closed(Controls),
    /// [`open`] asked for the window, which appears a moment later.
    Opening(Controls),
    Open(WindowHandle<ZeroView>),
}

impl Global for ZeroWindow {}

impl Default for ZeroWindow {
    fn default() -> Self {
        Self::Closed(Controls::new())
    }
}

impl ZeroWindow {
    fn take_controls(cx: &mut App) -> Controls {
        match cx.default_global() {
            Self::Closed(controls) | Self::Opening(controls) => std::mem::take(controls),
            Self::Open(_) => Controls::new(),
        }
    }
}

/// Whether the Zero window is open or about to be.
pub(crate) fn is_open(cx: &App) -> bool {
    matches!(
        cx.try_global(),
        Some(ZeroWindow::Opening(_) | ZeroWindow::Open(_))
    )
}

fn unsaved_in(controls: &Controls, cx: &App) -> Option<[u8; 6]> {
    controls
        .iter()
        .find(|(_, controls)| controls.read(cx).state.has_unsaved_zero())
        .map(|(uuid, _)| *uuid)
}

/// A tracker whose zero changed and wasn't saved before the Zero window closed. The change stays in
/// use, and in the window if it opens again, until the app closes.
pub(crate) fn left_unsaved(cx: &App) -> Option<[u8; 6]> {
    match cx.try_global()? {
        ZeroWindow::Closed(controls) => unsaved_in(controls, cx),
        ZeroWindow::Opening(_) | ZeroWindow::Open(_) => None,
    }
}

/// A tracker whose zero gets lost when the app closes.
pub(crate) fn unsaved(cx: &App) -> Option<[u8; 6]> {
    match cx.try_global()? {
        ZeroWindow::Closed(controls) | ZeroWindow::Opening(controls) => unsaved_in(controls, cx),
        ZeroWindow::Open(window) => unsaved_in(&window.read(cx).ok()?.controls, cx),
    }
}

pub(crate) fn open(monitor: DisplayId, cx: &mut App) {
    match *cx.default_global::<ZeroWindow>() {
        ZeroWindow::Closed(_) => {}
        ZeroWindow::Opening(_) => return,
        ZeroWindow::Open(window) => {
            if window
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
        }
    }
    let Some(display) = cx.find_display(monitor) else {
        tracing::warn!("Cannot open Zero: display {monitor:?} is no longer attached");
        return;
    };
    let options = fullscreen_options(display.as_ref(), WindowKind::Normal);
    let controls = ZeroWindow::take_controls(cx);
    cx.set_global(ZeroWindow::Opening(controls));
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| ZeroView::new(monitor, window, cx))
    });
    cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| {
            let state = match result {
                Ok(window) => ZeroWindow::Open(window),
                Err(error) => {
                    tracing::error!("Failed to open the Zero window: {error}");
                    ZeroWindow::Closed(ZeroWindow::take_controls(cx))
                }
            };
            cx.set_global(state);
        });
    })
    .detach();
}

struct ZeroView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    monitor: DisplayId,
    devices: Vec<Device>,
    /// Every tracker that was connected while this window is open.
    known: Vec<Device>,
    controls: Controls,
    selected_device: Option<[u8; 6]>,
    history: HistoryByDevice,
    tracking: HashMap<[u8; 6], (TrackingEvent, Instant)>,
    focus: FocusHandle,
    tracker_search: Entity<InputState>,
    /// Zero on each shot. Only lasts while this window is open, so a later session never moves a
    /// saved zero by surprise.
    zero_on_each_shot: bool,
    _focus_lost: Subscription,
    _hub_changed: Subscription,
    _workspace_changed: Subscription,
    control_changes: Vec<Subscription>,
    history_task: Option<Task<()>>,
    tracking_screen: tokio::sync::watch::Sender<Option<ScreenId>>,
    _impacts: Task<()>,
    _readiness: Task<()>,
}

impl ZeroView {
    fn new(monitor: DisplayId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        window.set_window_title("Zero tracker");
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(this) = this.upgrade() {
                this.update(cx, |zero, cx| zero.close(window, cx));
                false
            } else {
                cx.defer(crate::shell::activate_main);
                true
            }
        });
        // A button that was clicked has the focus, and loses it when it is disabled.
        let focus_lost = cx.on_focus_lost(window, |zero: &mut Self, window, cx| {
            zero.focus.focus(window, cx);
        });
        let tracker_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search trackers"));
        cx.observe(&tracker_search, |_, _, cx| cx.notify()).detach();
        let hub_changed = cx.observe_in(&hub, window, |zero, _, window, cx| {
            zero.sync_devices(window, cx);
        });
        let workspace_changed = cx.observe(&workspace, |zero, _, cx| {
            zero.sync_selection(cx);
            zero.refresh_readiness(cx);
            cx.notify();
        });
        let (tracking_screen, screen) = tokio::sync::watch::channel(None);
        let history = history::follow_tracking(&hub, screen, cx);
        let impacts = zeroing::zero_on_impact(&hub, cx);
        let readiness = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this.update(cx, Self::refresh_readiness).is_err() {
                    break;
                }
            }
        });
        let controls = ZeroWindow::take_controls(cx);
        let mut zero = Self {
            hub,
            workspace,
            monitor,
            devices: Vec::new(),
            known: Vec::new(),
            controls,
            selected_device: None,
            history: HistoryByDevice::new(),
            tracking: HashMap::new(),
            focus,
            tracker_search,
            zero_on_each_shot: false,
            _focus_lost: focus_lost,
            _hub_changed: hub_changed,
            _workspace_changed: workspace_changed,
            control_changes: Vec::new(),
            history_task: Some(history),
            tracking_screen,
            _impacts: impacts,
            _readiness: readiness,
        };
        for controls in zero.controls.values() {
            controls.update(cx, |controls, cx| controls.rebind_window(window, cx));
            zero.control_changes
                .push(cx.observe(controls, |zero, _, cx| {
                    zero.refresh_readiness(cx);
                    cx.notify();
                }));
        }
        zero.sync_devices(window, cx);
        zero
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        self.history_task.take();
        cx.set_global(ZeroWindow::Closed(std::mem::take(&mut self.controls)));
        window.remove_window();
        // Home says when a zero isn't saved, see `left_unsaved`.
        self.workspace.update(cx, |_, cx| cx.notify());
        cx.defer(crate::shell::activate_main);
    }

    /// Whether a field of the panel takes the keys.
    fn typing(&self, window: &Window, cx: &App) -> bool {
        self.tracker_search
            .focus_handle(cx)
            .contains_focused(window, cx)
            || self
                .controls
                .values()
                .any(|controls| controls.read(cx).typing(window, cx))
    }

    fn key_down(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if key == "escape" {
            if self
                .tracker_search
                .focus_handle(cx)
                .contains_focused(window, cx)
            {
                self.tracker_search
                    .update(cx, |search, cx| search.set_value("", window, cx));
                self.focus.focus(window, cx);
            } else {
                self.close(window, cx);
            }
        } else if key.eq_ignore_ascii_case("z") && !self.typing(window, cx) {
            self.capture_selected(None, cx);
        }
    }
}

impl Render for ZeroView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &PALETTE;
        let viewport = window.viewport_size();
        let diameter = target::diameter([viewport.width.as_f32(), viewport.height.as_f32()]);
        let selected = self
            .selected_device
            .and_then(|uuid| self.controls.get(&uuid))
            .cloned();
        let readiness = self.readiness(cx);
        let ready = readiness.is_ready();
        let (busy, changed) = selected.as_ref().map_or((false, false), |controls| {
            let controls = controls.read(cx);
            (controls.busy(), controls.state.unsaved)
        });
        let back = button("zero-return", "Back to Home", ButtonKind::Secondary, p)
            .icon_only(Icon::Back)
            .on_click(cx.listener(|zero, _, window, cx| zero.close(window, cx)));
        let title = div()
            .text_xl()
            .font_weight(FontWeight::BOLD)
            .text_color(p.fg_strong)
            .child("Zero tracker");
        let mut sidebar = div()
            .id("zero-sidebar")
            .size_full()
            .p_5()
            .flex()
            .flex_col()
            .gap_4()
            .occlude()
            .bg(p.surface_alt)
            .text_color(p.fg)
            .child(div().flex().items_center().gap_3().child(back).child(title))
            .child(div().text_sm().text_color(p.fg_muted).child(
                "The orange cross shows where your tracker aims. Zero until it matches your sights, then select Save zero.",
            ));
        sidebar = self.tracker_choice(sidebar, p, cx);
        for (&uuid, controls) in &self.controls {
            if self.selected_device != Some(uuid) && controls.read(cx).state.has_unsaved_zero() {
                sidebar = sidebar.child(
                    button(
                        (
                            "zero-unsaved-tracker",
                            u64::from_le_bytes([
                                uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5], 0, 0,
                            ]),
                        ),
                        format!(
                            "Not saved yet: {}",
                            crate::views::device_label_in(&controls.read(cx).device, &self.devices)
                        ),
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .on_click(cx.listener(move |zero, _, _, cx| {
                        zero.workspace
                            .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                        zero.sync_selection(cx);
                        zero.refresh_readiness(cx);
                    })),
                );
            }
        }
        let each_shot = self.zero_on_each_shot;
        let status = |readiness: Readiness| {
            let (what, next) = readiness.message(each_shot);
            let kind = if readiness.is_ready() {
                AlertKind::Success
            } else {
                AlertKind::Info
            };
            let what = div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child(what);
            alert(kind, p, div().child(what).child(next))
        };
        sidebar = sidebar.child(ui::steady(
            status(readiness),
            Readiness::ALL.into_iter().map(status),
        ));
        if let Some(controls) = selected {
            let kind = if each_shot || changed {
                ButtonKind::Secondary
            } else {
                ButtonKind::Primary
            };
            sidebar = sidebar
                .child(
                    button("zero-capture", "Zero now (Z key)", kind, p)
                        .disabled(!ready || busy)
                        .on_click(cx.listener(|zero, _, window, cx| {
                            zero.focus.focus(window, cx);
                            zero.capture_selected(None, cx);
                        })),
                )
                .child(
                    Checkbox::new("zero-each-shot")
                        .label("Zero on each shot")
                        .checked(each_shot)
                        .on_click(cx.listener(|zero, checked: &bool, window, cx| {
                            zero.zero_on_each_shot = *checked;
                            zero.focus.focus(window, cx);
                            cx.notify();
                        })),
                )
                .child(controls);
        }
        let mut surface = div()
            .id("zero-window")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|zero, event: &KeyDownEvent, window, cx| {
                // Ctrl+Z means undo elsewhere, so it must not take a new zero here.
                let modifiers = event.keystroke.modifiers;
                let shortcut = modifiers.control || modifiers.alt || modifiers.platform;
                if !event.is_held && !shortcut {
                    zero.key_down(&event.keystroke.key, window, cx);
                }
            }))
            .relative()
            .size_full()
            .font_family(theme::font(cx))
            .bg(p.canvas)
            .child(
                div()
                    .id("zero-target")
                    .absolute()
                    .size_full()
                    .on_click(cx.listener(|zero, _, window, cx| zero.focus.focus(window, cx)))
                    .child(target::target(diameter)),
            );
        if let Some((event, _)) = self
            .selected_device
            .and_then(|uuid| self.tracking.get(&uuid))
            && ready
        {
            surface = surface.child(target::aim(event.aimpoint.into()));
        }
        surface = surface.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(px(SIDEBAR_WIDTH))
                .child(scroll_area(
                    "zero-sidebar-scroll",
                    div().size_full(),
                    sidebar,
                )),
        );
        surface
    }
}

#[cfg(test)]
pub(crate) mod tests;
