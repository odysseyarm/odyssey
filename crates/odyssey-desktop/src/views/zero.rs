//! The zero window: a fullscreen target for aligning the selected tracker's aim with the screen.
//!
//! The target and the live aim share the window's full coordinate space, so both stay relative to
//! the screen.

mod device_controls;
mod device_state;
mod device_sync;
mod history;
mod shot_delay_control;
mod zeroing;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use device_controls::DeviceControls;
use gpui::component::checkbox::Checkbox;
use gpui::{
    App, AppContext as _, Context, Entity, FocusHandle, Global, Image, ImageFormat,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window, WindowHandle,
    WindowKind, div, img, px, relative,
};
use history::HistoryByDevice;
use odyssey_hub_common::config::MonitorKey;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::TrackingEvent;

use crate::components::screen_picker::{display_for_key, fullscreen_options};
use crate::components::scroll::scroll_area;
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card_title};
use crate::hub::{Hub, HubHandle};
use crate::theme::palette;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Target and live aim use the same full-window coordinate space, not sidebar bounds.
const ZERO_TARGET: nalgebra::Vector2<f32> = nalgebra::Vector2::new(0.5, 0.5);
const TARGET_IMAGE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/images/target.png"
));
const TARGET_IMAGE_SIZE: (f32, f32) = (2021.0, 2481.0);
const TARGET_MAX_WIDTH: f32 = 11.0 * 96.0;
const TARGET_MAX_WIDTH_FRACTION: f32 = 0.4;
const TRACKING_MAX_AGE: Duration = Duration::from_millis(500);

struct ZeroWindow(
    Option<WindowHandle<ZeroView>>,
    HashMap<[u8; 6], Entity<DeviceControls>>,
);
impl Global for ZeroWindow {}

struct OpeningZero;
impl Global for OpeningZero {}

pub(crate) fn is_open(cx: &App) -> bool {
    cx.try_global::<ZeroWindow>()
        .is_some_and(|state| state.0.is_some())
}

pub(crate) fn open(monitor: MonitorKey, cx: &mut App) {
    if cx.has_global::<OpeningZero>() {
        return;
    }
    if let Some(existing) = cx.try_global::<ZeroWindow>().and_then(|state| state.0)
        && existing
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let Some(display) = display_for_key(&monitor, cx) else {
        tracing::warn!("Cannot open Zero: display {monitor:?} is no longer attached");
        return;
    };
    let options = fullscreen_options(display.as_ref(), WindowKind::Normal);
    cx.set_global(OpeningZero);
    let opening = cx.open_window(options, move |window, cx| {
        cx.new(|cx| ZeroView::new(monitor, window, cx))
    });
    cx.spawn(async move |cx| {
        let result = opening.await;
        cx.update(|cx| {
            cx.remove_global::<OpeningZero>();
            match result {
                Ok(window) => cx.set_global(ZeroWindow(Some(window), HashMap::new())),
                Err(error) => tracing::error!("Failed to open the Zero window: {error}"),
            }
        });
    })
    .detach();
}

struct ZeroView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    monitor: MonitorKey,
    devices: Vec<Device>,
    controls: HashMap<[u8; 6], Entity<DeviceControls>>,
    selected_device: Option<[u8; 6]>,
    history: HistoryByDevice,
    tracking: HashMap<[u8; 6], (TrackingEvent, Instant)>,
    target: Arc<Image>,
    focus: FocusHandle,
    exit_confirmation: bool,
    /// Keep zeroing on each shot. Only lasts while this window is open, so a later
    /// session never moves a saved zero by surprise.
    zero_on_each_shot: bool,
    _hub_changed: Subscription,
    _workspace_changed: Subscription,
    control_changes: Vec<Subscription>,
    history_task: Option<Task<()>>,
    tracking_screen: tokio::sync::watch::Sender<Option<u8>>,
    _impacts: Task<()>,
    _readiness: Task<()>,
}

impl ZeroView {
    fn new(monitor: MonitorKey, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        window.set_window_title("Zero tracker");
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(this) = this.upgrade() {
                this.update(cx, |zero, cx| zero.request_close(window, cx));
                false
            } else {
                cx.defer(crate::shell::raise_main);
                true
            }
        });
        let hub_changed = cx.observe_in(&hub, window, |zero, _, window, cx| {
            zero.sync_devices(window, cx);
        });
        let workspace_changed = cx.observe(&workspace, |zero, _, cx| {
            zero.sync_selection(cx);
            zero.refresh_readiness(cx);
            cx.notify();
        });
        let (tracking_screen, screen) = tokio::sync::watch::channel(None);
        let history = history::follow_tracking(screen, cx);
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
        let controls = if cx.has_global::<ZeroWindow>() {
            std::mem::take(&mut cx.global_mut::<ZeroWindow>().1)
        } else {
            HashMap::new()
        };
        let mut zero = Self {
            hub,
            workspace,
            monitor,
            devices: Vec::new(),
            controls,
            selected_device: None,
            history: HistoryByDevice::new(),
            tracking: HashMap::new(),
            target: Arc::new(Image::from_bytes(ImageFormat::Png, TARGET_IMAGE.to_vec())),
            focus,
            exit_confirmation: false,
            zero_on_each_shot: true,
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

    fn needs_exit_warning(&self, cx: &App) -> bool {
        self.controls.values().any(|controls| {
            let controls = controls.read(cx);
            controls.state.needs_exit_warning() || controls.pending
        })
    }

    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for controls in self.controls.values() {
            controls.update(cx, |controls, cx| {
                controls.state.cancel("Stopped waiting for a shot.");
                cx.notify();
            });
        }
        if self.needs_exit_warning(cx) {
            self.exit_confirmation = true;
            self.focus.focus(window, cx);
            cx.notify();
        } else {
            self.leave(window, cx);
        }
    }

    fn leave(&mut self, window: &mut Window, cx: &mut App) {
        self.history_task.take();
        cx.set_global(ZeroWindow(None, std::mem::take(&mut self.controls)));
        window.remove_window();
        cx.defer(crate::shell::raise_main);
    }

    fn capture_now(&mut self, cx: &mut Context<Self>) {
        if self.exit_confirmation {
            return;
        }
        self.refresh_readiness(cx);
        if let Some(controls) = self
            .selected_device
            .and_then(|uuid| self.controls.get(&uuid))
            .cloned()
        {
            controls.update(cx, |controls, cx| {
                controls.state.arm(controls.ready && !controls.pending);
                cx.notify();
            });
            self.capture_selected(None, cx);
        }
    }

    fn key_down(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if key == "Escape" {
            if self.exit_confirmation {
                self.exit_confirmation = false;
                cx.notify();
            } else if let Some(controls) = self
                .selected_device
                .and_then(|uuid| self.controls.get(&uuid))
                .cloned()
                && controls.read(cx).state.armed
            {
                controls.update(cx, |controls, cx| {
                    controls
                        .state
                        .cancel("Stopped waiting for a shot. The zero is unchanged.");
                    cx.notify();
                });
            } else {
                self.request_close(window, cx);
            }
        } else if key.eq_ignore_ascii_case("z") && self.focus.is_focused(window) {
            self.capture_now(cx);
        }
    }
}

impl Render for ZeroView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let target_width =
            TARGET_MAX_WIDTH.min(window.viewport_size().width.as_f32() * TARGET_MAX_WIDTH_FRACTION);
        let target_height = target_width * TARGET_IMAGE_SIZE.1 / TARGET_IMAGE_SIZE.0;
        let selected = self
            .selected_device
            .and_then(|uuid| self.controls.get(&uuid))
            .cloned();
        let (ready, busy, changed) = selected.as_ref().map_or((false, false, false), |controls| {
            let controls = controls.read(cx);
            (
                controls.ready,
                controls.pending || controls.state.pending.is_some(),
                controls.state.unsaved,
            )
        });
        let mut sidebar = div().id("zero-sidebar").size_full().p_4().flex().flex_col().gap_3()
            .occlude()
            .bg(p.surface).text_color(p.fg)
            .child(card_title(p, "Zero tracker"))
            .child(div().text_sm().text_color(p.fg_muted).child("Zeroing makes the red crosshair match where you aim. When the crosshair stays on the center, select Save zero."))
            .child(button("zero-return", "Back to Setup", ButtonKind::Ghost, p).small()
                .on_click(cx.listener(|zero, _, window, cx| zero.request_close(window, cx))));
        let connected: Vec<_> = self
            .devices
            .iter()
            .filter(|device| device.events_connected)
            .collect();
        for device in &connected {
            let uuid = device.uuid;
            // With one tracker there is nothing to switch.
            if connected.len() == 1 && self.selected_device == Some(uuid) {
                sidebar = sidebar.child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(p.fg_strong)
                        .child(crate::views::device_label_in(device, &self.devices)),
                );
                continue;
            }
            sidebar = sidebar.child(
                button(
                    (
                        "zero-tracker",
                        u64::from_le_bytes([
                            uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5], 0, 0,
                        ]),
                    ),
                    format!(
                        "{}{}",
                        if self.selected_device == Some(uuid) {
                            "Zeroing: "
                        } else {
                            "Switch to "
                        },
                        crate::views::device_label_in(device, &self.devices)
                    ),
                    if self.selected_device == Some(uuid) {
                        ButtonKind::Secondary
                    } else {
                        ButtonKind::Ghost
                    },
                    p,
                )
                .small()
                .on_click(cx.listener(move |zero, _, window, cx| {
                    zero.workspace
                        .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                    zero.sync_selection(cx);
                    zero.refresh_readiness(cx);
                    zero.focus.focus(window, cx);
                })),
            );
        }
        for (&uuid, controls) in &self.controls {
            if self.selected_device != Some(uuid) && controls.read(cx).state.needs_exit_warning() {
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
        let message = self.readiness_message(cx);
        sidebar = sidebar.child(alert(
            if ready {
                AlertKind::Success
            } else {
                AlertKind::Info
            },
            p,
            div().child(message),
        ));
        if let Some(controls) = selected
            .as_ref()
            .filter(|_| Self::zero_may_be_the_cause(message))
        {
            let controls = controls.clone();
            sidebar = sidebar
                .child(div().text_sm().text_color(p.fg_muted).child("If this message stays while the tracker points at the screen, the tracker's zero may be the cause. Remove the zero, then zero again."))
                .child(button("zero-remove-hint", "Remove zero…", ButtonKind::Secondary, p).small()
                    .disabled(busy)
                    .on_click(move |_, _, cx| controls.update(cx, DeviceControls::ask_to_remove)));
        }
        if let Some(controls) = selected {
            let each_shot = self.zero_on_each_shot;
            sidebar = sidebar.child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(
                        Checkbox::new("zero-each-shot")
                            .checked(each_shot)
                            .on_click(cx.listener(|zero, checked: &bool, window, cx| {
                                zero.zero_on_each_shot = *checked;
                                if !*checked
                                    && let Some(controls) = zero
                                        .selected_device
                                        .and_then(|uuid| zero.controls.get(&uuid))
                                        .cloned()
                                {
                                    controls.update(cx, |controls, cx| {
                                        controls.state.cancel("Stopped waiting for a shot.");
                                        cx.notify();
                                    });
                                }
                                zero.focus.focus(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child("Keep zeroing on each shot")
                            .child(div().text_sm().text_color(p.fg_muted).child(
                                "Each shot replaces the unsaved zero. Uncheck to fire without changing the zero.",
                            )),
                    ),
            );
            sidebar = sidebar
                .child(
                    button(
                        "zero-capture",
                        if changed {
                            "Zero again without a shot (Z key)"
                        } else {
                            "Zero without a shot (Z key)"
                        },
                        if each_shot || changed {
                            ButtonKind::Secondary
                        } else {
                            ButtonKind::Primary
                        },
                        p,
                    )
                    .disabled(!ready || busy || self.exit_confirmation)
                    .on_click(cx.listener(|zero, _, window, cx| {
                        zero.focus.focus(window, cx);
                        zero.capture_now(cx);
                    })),
                )
                .child(controls);
        }
        let mut surface = div()
            .id("zero-window")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|zero, event: &KeyDownEvent, window, cx| {
                if !event.is_held {
                    zero.key_down(&event.keystroke.key, window, cx);
                }
            }))
            .relative()
            .size_full()
            .bg(p.canvas)
            .child(
                div()
                    .id("zero-target")
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|zero, _, window, cx| zero.focus.focus(window, cx)))
                    .child(
                        img(Arc::clone(&self.target))
                            .w(px(target_width))
                            .h(px(target_height)),
                    ),
            );
        if let Some((event, _)) = self
            .selected_device
            .and_then(|uuid| self.tracking.get(&uuid))
            && ready
        {
            surface = surface.child(
                div()
                    .absolute()
                    .left(relative(event.aimpoint.x.clamp(0., 1.)))
                    .top(relative(event.aimpoint.y.clamp(0., 1.)))
                    .child(
                        div()
                            .absolute()
                            .left(px(-14.))
                            .top(px(-1.))
                            .w(px(28.))
                            .h(px(2.))
                            .bg(p.danger),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(-1.))
                            .top(px(-14.))
                            .w(px(2.))
                            .h(px(28.))
                            .bg(p.danger),
                    ),
            );
        }
        surface = surface.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(px(320.))
                .child(scroll_area(
                    "zero-sidebar-scroll",
                    div().size_full(),
                    sidebar,
                )),
        );
        if self.exit_confirmation {
            surface = surface.child(div().absolute().inset_0().flex().items_center().justify_center()
                .bg(gpui::black().opacity(0.6))
                .child(div().w(px(480.)).p_5().rounded(px(crate::theme::RADIUS_LG)).bg(p.surface).text_color(p.fg).flex().flex_col().gap_3()
                    .child(card_title(p, "Unsaved zero"))
                    .child("If you leave without saving, Odyssey forgets this zero when you close the app.")
                    .child(button("zero-stay", "Cancel", ButtonKind::Primary, p)
                        .on_click(cx.listener(|zero, _, window, cx| { zero.exit_confirmation = false; zero.focus.focus(window, cx); cx.notify(); })))
                    .child(button("zero-leave", "Leave without saving", ButtonKind::Danger, p)
                        .on_click(cx.listener(|zero, _, window, cx| zero.leave(window, cx))))));
        }
        surface
    }
}
