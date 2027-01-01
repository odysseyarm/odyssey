//! The zero window's controls for one tracker: save, undo and remove the zero, then its mount: the
//! sight offset and the shot lookback.
//!
//! People watch this panel while they aim, so nothing in it moves by itself: every button is always
//! there, and messages have their own space.

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::{
    App, AppContext as _, Context, Div, Entity, Focusable as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Subscription, Window, div,
};
use odyssey_hub_common::config::DEFAULT_SIGHT_ORIGIN;
use odyssey_hub_common::device::{Availability, Device};
use odyssey_hub_common::events::TrackingEvent;
use odyssey_hub_server::HubService;
use tokio_util::sync::CancellationToken;

use super::device_state::{DeviceState, Failure, Operation, ZeroingShots};
use super::zeroing::{DISCONNECTED, SAVE_DISCONNECTED};
use crate::components::sight_offset::{Offset, SightOffset, field_text, parse_origin, presets};
use crate::components::ui::{self, AlertKind, ButtonKind, alert, button};
use crate::hub::Hub;
use crate::runtime;
use crate::theme::{PALETTE, Palette};
use crate::workspace::{Workspace, WorkspaceHandle};

pub(super) struct DeviceControls {
    pub(super) device: Device,
    pub(super) hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    pub(super) state: DeviceState,
    pub(super) ready: bool,
    pub(super) connected: bool,
    pub(super) shot_lookback_input: Entity<InputState>,
    pub(super) shown_revision: u64,
    /// The shot lookback is being read or written. `state` knows about changes of the zero.
    pub(super) settings_pending: bool,
    pub(super) lookback_loaded: bool,
    pub(super) lookback_error: Option<String>,
    pub(super) lookback_notice: Option<&'static str>,
    pub(super) disconnected: CancellationToken,
    /// The hub's sight origin, or `None` while it is assumed. Meaningless until `sight_loaded`.
    sight_offset: Option<[f32; 2]>,
    sight_loaded: bool,
    sight_inputs: Option<[Entity<InputState>; 2]>,
    sight_drawing: Entity<SightOffset>,
    input_events: Subscription,
}

const NOT_SAVED: &str = "The zero has changed but isn't saved yet. To keep it, select Save zero.";

const UNKNOWN: &str = "The last change got no answer, so the zero may be wrong. Zero again.";

impl DeviceControls {
    pub(super) fn new(
        device: Device,
        hub: Entity<Hub>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let state = DeviceState::new(workspace.read(cx).alignment(device.uuid));
        let (shot_lookback_input, input_events) =
            Self::bind_input(state.shot_lookback_ms(), window, cx);
        let mut controls = Self {
            device,
            hub,
            workspace,
            shown_revision: state.shot_lookback_revision(),
            state,
            ready: false,
            connected: true,
            shot_lookback_input,
            settings_pending: false,
            lookback_loaded: false,
            lookback_error: None,
            lookback_notice: None,
            disconnected: CancellationToken::new(),
            sight_offset: None,
            sight_loaded: false,
            sight_inputs: None,
            sight_drawing: cx.new(|_| SightOffset::new()),
            input_events,
        };
        controls.load_shot_lookback(cx);
        controls.load_sight_offset(cx);
        controls
    }

    fn bind_input(
        lookback_ms: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(lookback_ms.to_string())
                .validate(|typed, _| typed.chars().all(|c| c.is_ascii_digit()))
        });
        let events = cx.subscribe_in(&input, window, |controls, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                controls.shot_lookback_typed(window, cx);
            }
        });
        (input, events)
    }

    pub(super) fn rebind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (input, events) = Self::bind_input(self.state.shot_lookback_ms(), window, cx);
        self.shot_lookback_input = input;
        self.input_events = events;
        self.sight_inputs = None;
        self.shown_revision = self.state.shot_lookback_revision();
        self.ready = false;
        // A shot never changes a zero by surprise when the window opens again.
        self.state.zeroing_shots = ZeroingShots::None;
        if self.connected {
            self.load_shot_lookback(cx);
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
            if connected {
                self.disconnected = CancellationToken::new();
                self.load_shot_lookback(cx);
                self.load_sight_offset(cx);
            } else {
                self.disconnected.cancel();
                self.lookback_loaded = false;
                self.lookback_error = None;
            }
            cx.notify();
        }
    }

    fn load_sight_offset(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.hub.read(cx).service().filter(|_| self.connected) else {
            return;
        };
        let tracker = service.device(self.device.uuid);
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

    /// Whether the tracker can't take a change of its zero right now.
    fn locked(&self) -> bool {
        self.busy()
            || !self.connected
            || self.device.availability.alignment == Availability::Unavailable
    }

    /// Whether one of the fields here takes the keys.
    pub(super) fn typing(&self, window: &Window, cx: &App) -> bool {
        std::iter::once(&self.shot_lookback_input)
            .chain(self.sight_inputs.iter().flatten())
            .any(|input| input.focus_handle(cx).contains_focused(window, cx))
    }

    /// What came of the last change to the zero, or that it isn't saved.
    pub(super) fn message(&self) -> Option<(AlertKind, SharedString)> {
        let state = &self.state;
        if let Some(operation) = state.pending {
            return Some((AlertKind::Info, operation.label().into()));
        }
        if let Some(error) = &state.error {
            return Some((AlertKind::Danger, error.clone().into()));
        }
        let kind = if state.unsaved {
            AlertKind::Warning
        } else {
            AlertKind::Success
        };
        let text = match state.done {
            Some(operation) => operation.done(state.unsaved),
            None if state.unknown => UNKNOWN,
            None if state.unsaved => NOT_SAVED,
            None => return None,
        };
        Some((kind, text.into()))
    }

    pub(super) fn service(&mut self, cx: &mut Context<Self>) -> Option<HubService> {
        let service = self.hub.read(cx).service().filter(|_| self.connected);
        if service.is_none() {
            self.state.error = Some(
                "The tracker isn't connected. Turn it on or plug it in, then try again.".to_owned(),
            );
            cx.notify();
        }
        service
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
                    self.state.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let Some(service) = self.service(cx) else {
            return;
        };
        if !self.state.begin(operation) {
            return;
        }
        cx.notify();
        let reply = runtime::spawn(super::zeroing::run_operation(
            service.device(self.device.uuid),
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
}

impl Render for DeviceControls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &PALETTE;
        self.show_shot_lookback(window, cx);
        let locked = self.locked();
        let unsaved = self.state.unsaved;
        let action = |id, label, kind, operation, enabled: bool| {
            button(id, label, kind, p)
                .disabled(locked || !enabled)
                .on_click(cx.listener(move |controls, _, _, cx| {
                    controls.start_operation(operation, None, cx);
                }))
        };
        let save = action(
            "zero-save",
            "Save zero",
            if unsaved {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            Operation::Save,
            self.state.can_save() && self.sight_inputs.is_none(),
        );
        let undo = action(
            "zero-undo",
            "Undo",
            ButtonKind::Secondary,
            Operation::Undo,
            self.state.can_undo(),
        );
        let reset = action(
            "zero-reset",
            "Go back to saved zero",
            ButtonKind::Ghost,
            Operation::Reset,
            unsaved,
        );
        let clear = action(
            "zero-clear",
            "Remove zero",
            ButtonKind::Ghost,
            Operation::Clear,
            true,
        );
        let line = |(kind, text): (AlertKind, SharedString)| alert(kind, p, div().child(text));
        let possible = Operation::ALL
            .into_iter()
            .flat_map(|operation| [operation.label(), operation.done(true)])
            .chain([NOT_SAVED, UNKNOWN, DISCONNECTED, SAVE_DISCONNECTED])
            .map(|text| line((AlertKind::Info, text.into())));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(save))
                    .child(undo),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(reset.small())
                    .child(clear.small()),
            )
            .child(ui::steady(
                div().children(self.message().map(line)),
                possible,
            ))
            .child(self.mount(p, cx))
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
                    .child(ui::choices(
                        p,
                        presets().map(|(name, origin)| {
                            let inputs = [left.clone(), below.clone()];
                            let kind = ButtonKind::choice(shown == Offset::Typed(origin));
                            button(name, name, kind, p).disabled(busy).on_click(
                                move |_, window, cx| {
                                    for (input, text) in inputs.iter().zip(field_text(origin)) {
                                        input.update(cx, |input, cx| {
                                            input.set_value(text, window, cx);
                                        });
                                    }
                                },
                            )
                        }),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .children([("Left of sight (mm)", left), ("Below sight (mm)", below)].map(
                                |(label, input)| {
                                    div().flex_1().min_w_0().child(label).child(
                                        Input::new(input).disabled(busy),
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
        body = body.child(self.shot_lookback_row(p, cx)).child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("Odyssey reads your aim this many milliseconds before each shot."),
        );
        if let Some(notice) = self.lookback_notice {
            body = body.child(div().text_sm().text_color(p.fg_muted).child(notice));
        }
        if self.connected && !self.lookback_loaded && !self.settings_pending {
            let error = self
                .lookback_error
                .clone()
                .unwrap_or_else(|| "Couldn't read the shot lookback.".to_owned());
            body = body.child(alert(
                AlertKind::Danger,
                p,
                div().flex().flex_col().gap_2().child(error).child(
                    button(
                        "zero-reload-lookback",
                        "Reload shot lookback",
                        ButtonKind::Secondary,
                        p,
                    )
                    .small()
                    .disabled(self.busy())
                    .on_click(cx.listener(|controls, _, _, cx| controls.load_shot_lookback(cx))),
                ),
            ));
        }
        body
    }
}
