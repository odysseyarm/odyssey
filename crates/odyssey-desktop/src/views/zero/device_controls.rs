//! The zero window's controls for one tracker: save, undo and remove the zero, then its mount: the
//! sight offset and the shot delay.

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::{
    App, AppContext as _, Context, Div, Entity, IntoElement, ParentElement as _, Render,
    Styled as _, Subscription, Window, div, px,
};
use odyssey_hub_client::client::Client;
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;
use odyssey_hub_common::device::{Availability, Device};
use odyssey_hub_common::events::TrackingEvent;
use tokio_util::sync::CancellationToken;

use super::device_state::{DeviceState, Failure, Operation};
use crate::components::sight_offset::{Offset, SightOffset, field_text, parse_origin, presets};
use crate::components::ui::{AlertKind, ButtonKind, alert, button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::{Palette, palette};
use crate::workspace::{Workspace, WorkspaceHandle};

pub(super) struct DeviceControls {
    pub(super) device: Device,
    pub(super) hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    pub(super) state: DeviceState,
    pub(super) ready: bool,
    pub(super) connected: bool,
    pub(super) shot_delay_input: Entity<InputState>,
    pub(super) shown_revision: u64,
    /// The shot delay is being read or written. `state` knows about changes of the zero.
    pub(super) settings_pending: bool,
    pub(super) delay_loaded: bool,
    pub(super) delay_error: Option<String>,
    pub(super) delay_notice: Option<&'static str>,
    pub(super) disconnected: CancellationToken,
    /// The hub's sight origin, or `None` while it is assumed. Meaningless until `sight_loaded`.
    sight_offset: Option<[f32; 2]>,
    sight_loaded: bool,
    sight_inputs: Option<[Entity<InputState>; 2]>,
    sight_drawing: Entity<SightOffset>,
    input_events: Subscription,
}

impl DeviceControls {
    pub(super) fn new(
        device: Device,
        hub: Entity<Hub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let state = DeviceState::new(workspace.read(cx).alignment(device.uuid));
        let (shot_delay_input, input_events) = Self::bind_input(state.shot_delay_ms(), window, cx);
        let mut controls = Self {
            device,
            hub,
            workspace,
            shown_revision: state.shot_delay_revision(),
            state,
            ready: false,
            connected: true,
            shot_delay_input,
            settings_pending: false,
            delay_loaded: false,
            delay_error: None,
            delay_notice: None,
            disconnected: CancellationToken::new(),
            sight_offset: None,
            sight_loaded: false,
            sight_inputs: None,
            sight_drawing: cx.new(|_| SightOffset::new()),
            input_events,
        };
        controls.load_shot_delay(cx);
        controls.load_sight_offset(cx);
        controls
    }

    fn bind_input(
        delay_ms: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(delay_ms.to_string())
                .validate(|typed, _| typed.chars().all(|c| c.is_ascii_digit()))
        });
        let events = cx.subscribe_in(&input, window, |controls, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                controls.shot_delay_typed(window, cx);
            }
        });
        (input, events)
    }

    pub(super) fn rebind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (input, events) = Self::bind_input(self.state.shot_delay_ms(), window, cx);
        self.shot_delay_input = input;
        self.input_events = events;
        self.sight_inputs = None;
        self.shown_revision = self.state.shot_delay_revision();
        self.ready = false;
        self.state.cancel("Stopped waiting for a shot.");
        if self.connected {
            self.load_shot_delay(cx);
            self.load_sight_offset(cx);
        }
    }

    pub(super) fn sync_connection(&mut self, device: Option<Device>, cx: &mut Context<Self>) {
        let connected = device.is_some();
        if let Some(device) = device {
            self.device = device;
        }
        if self.connected != connected {
            self.connected = connected;
            self.ready = false;
            self.state
                .cancel("The tracker disconnected. Stopped waiting for a shot.");
            if connected {
                self.disconnected = CancellationToken::new();
                self.load_shot_delay(cx);
                self.load_sight_offset(cx);
            } else {
                self.disconnected.cancel();
                self.sight_loaded = false;
                self.delay_loaded = false;
                self.delay_error =
                    Some("The tracker disconnected. Reconnect it to continue.".to_owned());
            }
            cx.notify();
        }
    }

    fn load_sight_offset(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.hub.read(cx).client().filter(|_| self.connected) else {
            return;
        };
        let tracker = client.device(self.device.clone());
        let reply = runtime::spawn(async move { tracker.sight_offset().await });
        cx.spawn(async move |this, cx| match reply.await {
            Ok(Ok(origin)) => {
                let _ = this.update(cx, |controls, cx| {
                    controls.sight_offset = origin;
                    controls.sight_loaded = true;
                    cx.notify();
                });
            }
            Ok(Err(error)) => tracing::warn!("Couldn't read the sight offset: {error}"),
            Err(error) => tracing::warn!("Couldn't read the sight offset: {error}"),
        })
        .detach();
    }

    /// Whether the tracker still answers something, so that the next command has to wait.
    pub(super) fn busy(&self) -> bool {
        self.settings_pending || self.state.pending.is_some()
    }

    fn alignment_unavailable(&self) -> bool {
        self.device.availability.alignment == Availability::Unavailable
    }

    /// Whether the tracker can't take a change of its zero right now.
    fn locked(&self) -> bool {
        self.busy() || !self.connected || self.alignment_unavailable()
    }

    pub(super) fn client(&mut self, cx: &mut Context<Self>) -> Option<Client> {
        let client = self.hub.read(cx).client().filter(|_| self.connected);
        if client.is_none() {
            self.state.error = Some(
                "The tracker isn't connected. Turn it on or plug it in, then try again.".to_owned(),
            );
            cx.notify();
        }
        client
    }

    pub(super) fn start_operation(
        &mut self,
        operation: Operation,
        sample: Option<TrackingEvent>,
        cx: &mut Context<Self>,
    ) {
        if self.locked() || (operation == Operation::Save && self.sight_inputs.is_some()) {
            return;
        }
        if operation == Operation::Apply && !self.ready {
            return;
        }
        let origin = if operation == Operation::Apply
            && let Some([left, below]) = &self.sight_inputs
        {
            match parse_origin(
                left.read(cx).value().as_ref(),
                below.read(cx).value().as_ref(),
            ) {
                Ok(origin) => Some(origin.map(|m| m as f32)),
                Err(error) => {
                    self.state.armed = false;
                    self.state.error = Some(error);
                    self.state.retry = None;
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let Some(client) = self.client(cx) else {
            return;
        };
        if !self.state.begin(operation) {
            return;
        }
        cx.notify();
        let reply = runtime::spawn(super::zeroing::run_operation(
            client,
            self.device.clone(),
            operation,
            sample,
            origin,
            self.state.unsaved,
            self.disconnected.clone(),
        ));
        // Keep acknowledgement handling alive even if the user explicitly leaves mid-operation.
        let controls = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = reply.await.unwrap_or_else(|error| {
                Err(Failure {
                    message: format!(
                        "An unknown error occurred, so the zero may be wrong. Zero again. ({error})"
                    ),
                    unknown: true,
                })
            });
            controls.update(cx, |controls, cx| {
                let update_alignment =
                    result.is_ok() || result.as_ref().is_err_and(|failure| failure.unknown);
                if result.is_ok() {
                    controls.sight_inputs = None;
                    controls.sight_offset = origin.or(controls.sight_offset);
                }
                controls.state.finish(operation, result);
                if update_alignment {
                    controls.workspace.update(cx, |workspace, cx| {
                        workspace.set_alignment(controls.device.uuid, controls.state.alignment, cx);
                    });
                }
                controls.load_sight_offset(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn remove_zero(&mut self, cx: &mut Context<Self>) {
        self.start_operation(Operation::Clear, None, cx);
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        match self.state.retry {
            Some(Operation::Apply) => {
                self.state.error = None;
                self.state.retry = None;
                self.state.notice = Some("Aim at the center of the target and zero again.");
            }
            Some(operation) => self.start_operation(operation, None, cx),
            None => {}
        }
        cx.notify();
    }
}

impl Render for DeviceControls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        self.show_shot_delay(window, cx);
        let locked = self.locked();
        let locked_or_armed = locked || self.state.armed;
        let mut body = div().flex().flex_col().gap_3();
        if self.alignment_unavailable() {
            body = body.child(alert(
                AlertKind::Warning,
                p,
                div().child("Zero needs compatible marker and motion data. Choose another tracker or check for updates in Devices."),
            ));
        }
        if let Some(operation) = self.state.pending {
            body = body.child(alert(AlertKind::Info, p, div().child(operation.label())));
        }
        if self.state.unsaved {
            body = body.child(alert(AlertKind::Warning, p, div().child(if self.state.unknown {
                "Odyssey couldn't confirm the last change, so the zero may be wrong. Zero again before you save."
            } else {
                "The zero has changed but isn't saved yet. To keep it, select Save zero."
            })));
            body = body.child(
                button("zero-save", "Save zero", ButtonKind::Primary, p)
                    .disabled(locked_or_armed || self.state.unknown || self.sight_inputs.is_some())
                    .on_click(cx.listener(|controls, _, _, cx| {
                        controls.start_operation(Operation::Save, None, cx);
                    })),
            );
            body = body.child(
                button(
                    "zero-reset",
                    "Go back to saved zero",
                    ButtonKind::Secondary,
                    p,
                )
                .small()
                .disabled(locked_or_armed)
                .on_click(cx.listener(|controls, _, _, cx| {
                    controls.start_operation(Operation::Reset, None, cx);
                })),
            );
        }
        if let Some(notice) = self.state.notice {
            body = body.child(div().text_sm().text_color(p.fg_muted).child(notice));
        }
        if self.state.can_undo() {
            body = body.child(
                button("zero-undo", "Undo", ButtonKind::Secondary, p)
                    .small()
                    .disabled(locked_or_armed)
                    .on_click(cx.listener(|controls, _, _, cx| {
                        controls.start_operation(Operation::Undo, None, cx);
                    })),
            );
        }
        if self.state.armed {
            body = body.child(alert(AlertKind::Info, p, div().child("Waiting for your shot… Fire at the center of the target. To zero now instead, press the Z key. To stop waiting, press Escape.")))
                .child(button("zero-cancel-shot", "Stop waiting", ButtonKind::Secondary, p)
                    .on_click(cx.listener(|controls, _, _, cx| {
                        controls.state.cancel("Stopped waiting for a shot. The zero is unchanged.");
                        cx.notify();
                    })));
        }
        if let Some(error) = &self.state.error {
            let mut content = div().flex().flex_col().gap_2().child(error.clone());
            if self.state.retry.is_some() {
                content = content.child(
                    button("zero-retry", "Try again", ButtonKind::Secondary, p)
                        .small()
                        .disabled(locked)
                        .on_click(cx.listener(|controls, _, _, cx| controls.retry(cx))),
                );
            }
            body = body.child(alert(AlertKind::Danger, p, content));
        }
        if let Some(error) = &self.delay_error {
            body = body.child(alert(
                AlertKind::Danger,
                p,
                div().flex().flex_col().gap_2().child(error.clone()).child(
                    button(
                        "zero-reload-delay",
                        "Reload shot delay",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(self.busy() || !self.connected)
                    .on_click(cx.listener(|controls, _, _, cx| controls.load_shot_delay(cx))),
                ),
            ));
        }
        body = body.child(
            button("zero-clear", "Remove zero", ButtonKind::Ghost, p)
                .small()
                .disabled(locked_or_armed)
                .on_click(cx.listener(|controls, _, _, cx| controls.remove_zero(cx))),
        );
        body.child(self.mount(p, cx))
    }
}

impl DeviceControls {
    /// What the drawing shows: the typed offset while it is edited, else the hub's.
    fn shown_offset(&self, cx: &App) -> Offset {
        if let Some([left, below]) = &self.sight_inputs
            && let Ok(typed) = parse_origin(
                left.read(cx).value().as_ref(),
                below.read(cx).value().as_ref(),
            )
        {
            return Offset::Typed(typed.map(|m| m as f32));
        }
        self.sight_offset.map_or(Offset::Assumed, Offset::Saved)
    }

    /// Where the tracker sits and when it takes a shot, which are both set once for a mount.
    fn mount(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let busy = self.busy();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .border_t_1()
            .border_color(p.line)
            .pt_3();
        if self.sight_loaded {
            let shown = self.shown_offset(cx);
            self.sight_drawing
                .update(cx, |drawing, cx| drawing.show(shown, cx));
            body = body.child(self.sight_drawing.clone());
            if let Some([left, below]) = &self.sight_inputs {
                body = body
                    .child(div().flex().flex_wrap().gap_2().children(presets().map(
                        |(name, origin)| {
                            let inputs = [left.clone(), below.clone()];
                            let kind = if shown == Offset::Typed(origin) {
                                ButtonKind::Selected
                            } else {
                                ButtonKind::Secondary
                            };
                            button(name, name, kind, p)
                                .small()
                                .disabled(busy)
                                .on_click(move |_, window, cx| {
                                    for (input, text) in inputs.iter().zip(field_text(origin)) {
                                        input.update(cx, |input, cx| {
                                            input.set_value(text, window, cx);
                                        });
                                    }
                                })
                        },
                    )))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children([("Left of sight (mm)", left), ("Below sight (mm)", below)].map(
                                |(label, input)| {
                                    div().flex_1().min_w_0().child(label).child(
                                        Input::new(input).disabled(busy).h(px(36.)),
                                    )
                                },
                            )),
                    )
                    .child(div().text_sm().text_color(p.fg_muted).child(
                        "Use negative values for right or above. Zero again to apply the offset, then select Save zero to keep it.",
                    ))
                    .child(
                        button("zero-cancel-sight", "Cancel sight offset edit", ButtonKind::Ghost, p)
                            .small()
                            .disabled(busy)
                            .on_click(cx.listener(|controls, _, _, cx| {
                                controls.sight_inputs = None;
                                controls.state.error = None;
                                cx.notify();
                            })),
                    );
            } else {
                body = body.child(
                    button(
                        "zero-edit-sight",
                        "Edit sight offset",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(self.locked())
                    .on_click(cx.listener(|controls, _, window, cx| {
                        let default: [f32; 2] = DEFAULT_SIGHT_ORIGIN.xy().into();
                        let [left, below] = field_text(controls.sight_offset.unwrap_or(default));
                        let [no_left, no_below] = field_text(default);
                        controls.sight_inputs =
                            Some([(left, no_left), (below, no_below)].map(|(text, blank)| {
                                let input = cx.new(|cx| {
                                    let mut input = InputState::new(window, cx).placeholder(blank);
                                    input.set_value(text, window, cx);
                                    input
                                });
                                // The drawing follows what is typed.
                                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                                input
                            }));
                        cx.notify();
                    })),
                );
            }
        }
        body = body.child(self.shot_delay_row(p, cx)).child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("Odyssey reads your aim this many milliseconds before each shot."),
        );
        if let Some(notice) = self.delay_notice {
            body = body.child(div().text_sm().text_color(p.fg_muted).child(notice));
        }
        body
    }
}
