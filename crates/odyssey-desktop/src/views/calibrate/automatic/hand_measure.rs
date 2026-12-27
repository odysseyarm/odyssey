//! The "measure the size by hand" helper: a tape measure on a line the screen
//! draws, or a credit card against a frame it draws.
//!
//! [`HandMeasure`] owns the helper's state and its pattern window, so the
//! automatic wizard and the manual calibration share one implementation. A host
//! holds the entity, opens it for a display, shows it beside its own size
//! question and reacts to [`HandMeasureEvent`]. The controls are drawn here; the
//! line or frame is shown by the pattern window on the monitor being measured
//! (see `PatternMode::Ruler` and `Card`).

use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::slider::{Slider, SliderEvent, SliderState};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Context, Div, Entity, EventEmitter,
    FontWeight, IntoElement, ParentElement as _, Render, Rgba, SharedString, Styled as _,
    Subscription, Task, Window, div, px,
};
use odyssey_autocalib::pattern::Pattern;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::pattern_window::{
    self, HostWindow, PatternDisplay, PatternEvent, PatternLoss, PatternMode,
};
use super::reference::{
    self, Agreement, CARD_STEP_PX, CardFrame, Method, Reference, ReferenceError, Unit,
};
use super::ui::{amber_alert, segmented};
use crate::components::screen_picker::{MonitorInfo, MonitorSelection};
use crate::components::ui::{ButtonKind, button};
use crate::components::wizard::{Icon, icon, with_alpha};
use crate::theme::{Palette, RADIUS_LG, palette};

/// How far the slider may sit from the model's value before it is moved.
const SLIDER_EPSILON: f32 = 1e-4;

/// What to tell someone when a picture did not land on the display they chose.
pub(super) const WRONG_MONITOR_ADVICE: &str = "The pattern opened on the wrong display. In your window settings, allow \"Calibration pattern\" to open full screen on the display you chose, then try again.";

/// What the host learns from the helper.
pub(crate) enum HandMeasureEvent {
    /// The tech took the reading as the size of this monitor's picture.
    Applied(MonitorInfo, Reference),
    /// The picture was lost, so the measurement stopped.
    Stopped(PatternLoss),
}

/// What to tell someone when the measurement stopped because the picture was lost.
pub(crate) const fn stopped_advice(loss: PatternLoss) -> &'static str {
    match loss {
        PatternLoss::Closed => {
            "The line or frame was closed, so the measurement stopped. Start it again."
        }
        PatternLoss::WrongMonitor => WRONG_MONITOR_ADVICE,
    }
}

/// What the host knows about the display that the card's start size depends on.
#[derive(Clone, Copy, Default)]
pub(crate) struct Target {
    /// Width and height in meters the display reports for itself, when usable.
    pub panel_size_m: Option<[f64; 2]>,
    pub projected: bool,
}

/// The helper while it is open.
#[derive(Clone)]
struct Open {
    /// The monitor showing the line or card.
    monitor: MonitorInfo,
    method: Method,
    /// The card frame's width on the screen, in pixels.
    card_px: f64,
    /// The narrowest and widest the card frame may be.
    card_bounds: (f64, f64),
    /// The length typed from the tape, and the unit it was read in.
    tape_text: String,
    tape_unit: Unit,
    /// The picture would cover the host's window (a single screen), so it is
    /// shown on request, over the window.
    covers: bool,
}

impl Open {
    fn mode(&self) -> PatternMode {
        match self.method {
            Method::Tape => PatternMode::Ruler {
                line_px: reference::tape_line_px(self.monitor.key.width),
                covers_wizard: self.covers,
            },
            Method::Card => PatternMode::Card {
                width_px: self.card_px,
                covers_wizard: self.covers,
            },
        }
    }
}

pub(crate) struct HandMeasure {
    monitors: Entity<MonitorSelection>,
    /// The selected display that the open helper or the problem is about.
    display: Option<MonitorInfo>,
    /// The host's own window, where the picture may land on top of it.
    host: AnyWindowHandle,
    host_window: HostWindow,
    open: Option<Open>,
    /// What the display reports for itself, to compare the reading with.
    panel_size_m: Option<[f64; 2]>,
    /// Why the helper would not open or show its picture, shown beside its
    /// buttons where the tech is looking.
    problem: Option<String>,
    pattern: Option<PatternDisplay>,
    pattern_events: UnboundedSender<PatternEvent>,
    tape: Entity<InputState>,
    card: Entity<SliderState>,
    /// The unit the tape field's placeholder was last written for.
    placeholder_unit: Option<Unit>,
    _pump: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HandMeasureEvent> for HandMeasure {}

impl HandMeasure {
    pub(crate) fn new(
        monitors: Entity<MonitorSelection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tape = cx.new(|cx| InputState::new(window, cx));
        let card = cx.new(|_| SliderState::new().step(CARD_STEP_PX as f32));
        let (pattern_events, mut receiver) = unbounded_channel::<PatternEvent>();
        let pump = cx.spawn(async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                if this
                    .update(cx, |this, cx| this.on_pattern_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let subscriptions = vec![
            // A picture or a problem on the old monitor means nothing for the new one, and a
            // reading in pixels nothing for another resolution.
            cx.observe(&monitors, |this, monitors, cx| {
                let display = monitors.read(cx).selected_monitor();
                let same = match (&this.display, display) {
                    (Some(old), Some(new)) => old.same_pixels(new),
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    this.display = display.cloned();
                    this.cancel(cx);
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                this.host_window = HostWindow::of(window, cx);
            }),
            cx.subscribe_in(&tape, window, |this, tape, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = tape.read(cx).value().to_string();
                    this.set_tape_text(text, cx);
                }
            }),
            cx.subscribe(&card, |this, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    this.set_card_px(f64::from(value.start()), cx);
                }
            }),
            // Closing the host drops this entity, and the picture is a separate
            // window that has to be closed too.
            cx.on_release(Self::close_pattern),
        ];
        Self {
            display: monitors.read(cx).selected_monitor().cloned(),
            monitors,
            host: window.window_handle(),
            host_window: HostWindow::of(window, cx),
            open: None,
            panel_size_m: None,
            problem: None,
            pattern: None,
            pattern_events,
            tape,
            card,
            placeholder_unit: None,
            _pump: pump,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Whether there is anything to draw: the open helper or a problem.
    pub(crate) fn is_shown(&self) -> bool {
        self.open.is_some() || self.problem.is_some()
    }

    /// Records what the display reports for itself.
    pub(crate) fn set_panel(&mut self, panel_size_m: Option<[f64; 2]>, cx: &mut Context<Self>) {
        if self.panel_size_m != panel_size_m {
            self.panel_size_m = panel_size_m;
            cx.notify();
        }
    }

    /// Shows why the helper cannot open.
    pub(crate) fn fail(&mut self, problem: &str, cx: &mut Context<Self>) {
        self.problem = Some(problem.into());
        cx.notify();
    }

    /// Whether a fullscreen picture on the selected monitor would cover (part
    /// of) the host's own window.
    fn covers_host(&self, cx: &App) -> bool {
        self.monitors
            .read(cx)
            .selected_monitor()
            .is_some_and(|display| self.host_window.covered_by(display))
    }

    /// Opens the helper for `key`, the selected monitor. On a second screen its
    /// line or card goes up at once and the controls stay with the host. If the
    /// picture would cover the host's window, as on a single screen, it is shown
    /// on request instead (`show_picture`), over the window.
    pub(crate) fn open(
        &mut self,
        method: Method,
        monitor: MonitorInfo,
        target: Target,
        cx: &mut Context<Self>,
    ) {
        self.problem = None;
        let covers = self.covers_host(cx);
        let width_mm = target.panel_size_m.map(|[width_m, _]| width_m * 1000.0);
        let key = &monitor.key;
        let card = CardFrame::new(width_mm, key.width, key.height, target.projected);
        let open = Open {
            monitor,
            method,
            card_px: card.start,
            card_bounds: (card.narrowest, card.widest),
            tape_text: String::new(),
            tape_unit: Unit::Inches,
            covers,
        };
        self.close_pattern(cx);
        if !covers && !self.put_up(&open.monitor, open.mode(), cx) {
            self.problem = Some(NO_PICTURE.into());
            cx.notify();
            return;
        }
        self.panel_size_m = target.panel_size_m;
        self.open = Some(open);
        cx.notify();
    }

    fn put_up(&mut self, monitor: &MonitorInfo, mode: PatternMode, cx: &mut Context<Self>) -> bool {
        let key = &monitor.key;
        if key.height == 0 {
            return false;
        }
        let aspect = f64::from(key.width) / f64::from(key.height);
        let Some(opened) = pattern_window::open(
            monitor.id,
            (key.width, key.height),
            Pattern::new(aspect),
            mode,
            self.pattern_events.clone(),
            cx,
        ) else {
            return false;
        };
        if let Some(previous) = self.pattern.replace(opened) {
            previous.close(cx);
        }
        true
    }

    /// Single screen: puts the picture up over the host's window. The window is
    /// not minimized, so the keys that resize the frame and the close that
    /// brings it back still reach the host. Closing the picture (Escape or
    /// Enter) shows the window again.
    fn show_picture(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.clone() else {
            return;
        };
        self.problem = None;
        if !self.put_up(&open.monitor, open.mode(), cx) {
            self.problem = Some(NO_PICTURE.into());
        }
        cx.notify();
    }

    /// Sends the open helper's current picture to its window, if one is up.
    fn refresh_picture(&self, cx: &mut App) {
        if let (Some(open), Some(pattern)) = (&self.open, &self.pattern) {
            pattern.show(open.mode(), cx);
        }
    }

    /// Switches the open helper between the tape and the card.
    fn set_method(&mut self, method: Method, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.method = method;
        self.refresh_picture(cx);
        cx.notify();
    }

    /// Resizes the card frame, within its bounds.
    fn set_card_px(&mut self, px: f64, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let (lo, hi) = open.card_bounds;
        open.card_px = reference::snap(px).clamp(lo, hi);
        self.refresh_picture(cx);
        cx.notify();
    }

    /// The card frame, resized from the keyboard on the picture itself.
    fn nudge_card(&mut self, steps: i32, cx: &mut Context<Self>) {
        let px = match self.open.as_ref() {
            Some(open) if open.method == Method::Card => open.card_px,
            _ => return,
        };
        self.set_card_px(px + f64::from(steps) * CARD_STEP_PX, cx);
    }

    /// Records what was read off the tape.
    fn set_tape_text(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.tape_text = text;
            cx.notify();
        }
    }

    fn set_tape_unit(&mut self, unit: Unit, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.tape_unit = unit;
            cx.notify();
        }
    }

    /// What the helper gives right now: nothing when it is closed.
    fn reading(&self) -> Option<Result<Reference, ReferenceError>> {
        let open = self.open.as_ref()?;
        Some(match open.method {
            Method::Card => Reference::from_card(open.card_px),
            Method::Tape => {
                reference::parse_length_mm(&open.tape_text, open.tape_unit).and_then(|mm| {
                    Reference::from_tape(
                        f64::from(reference::tape_line_px(open.monitor.key.width)),
                        mm,
                    )
                })
            }
        })
    }

    /// Hands the reading to the host as the screen's size and closes.
    fn apply(&mut self, cx: &mut Context<Self>) {
        let (Some(Ok(reading)), Some(open)) = (self.reading(), self.open.as_ref()) else {
            return;
        };
        let monitor = open.monitor.clone();
        self.cancel(cx);
        cx.emit(HandMeasureEvent::Applied(monitor, reading));
    }

    /// Closes the helper with its picture and any problem it shows.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.is_shown() {
            return;
        }
        self.open = None;
        self.problem = None;
        self.close_pattern(cx);
        cx.notify();
    }

    fn close_pattern(&mut self, cx: &mut App) {
        if let Some(pattern) = self.pattern.take() {
            pattern.close(cx);
        }
    }

    /// Brings the host's window to the front.
    fn focus_host(&self, cx: &mut Context<Self>) {
        let host = self.host;
        // Deferred: this may run inside an update of the host window.
        cx.defer(move |cx| {
            let _ = host.update(cx, |_, window, _| crate::window_visibility::raise(window));
        });
    }

    /// Reacts to the picture's window: the card frame resized from the
    /// keyboard, or the window lost.
    fn on_pattern_event(&mut self, event: PatternEvent, cx: &mut Context<Self>) {
        match event {
            PatternEvent::Capture | PatternEvent::Brightness(_) => {}
            PatternEvent::Nudge(steps) => self.nudge_card(steps, cx),
            PatternEvent::Lost(loss) => self.on_lost(loss, cx),
        }
    }

    /// The picture went away. When it covered the host's window, closing it is
    /// the way back to the host.
    fn on_lost(&mut self, loss: PatternLoss, cx: &mut Context<Self>) {
        let Some(covers) = self.open.as_ref().map(|open| open.covers) else {
            return;
        };
        if !covers {
            self.cancel(cx);
            cx.emit(HandMeasureEvent::Stopped(loss));
            return;
        }
        self.close_pattern(cx);
        self.focus_host(cx);
        if loss == PatternLoss::WrongMonitor {
            self.problem = Some(WRONG_MONITOR_ADVICE.into());
        }
        cx.notify();
    }

    /// Mirrors the model into the two inputs. Programmatic sets emit no events,
    /// so this cannot echo back into the model.
    fn sync(&mut self, open: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if self.tape.read(cx).value() != open.tape_text.as_str() {
            let text = open.tape_text.clone();
            self.tape
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        if self.placeholder_unit.replace(open.tape_unit) != Some(open.tape_unit) {
            let placeholder = if open.tape_unit == Unit::Inches {
                "47 5/8"
            } else {
                "121.0"
            };
            self.tape.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
            });
        }

        let (lo, hi) = (open.card_bounds.0 as f32, open.card_bounds.1 as f32);
        let value = open.card_px as f32;
        let (state_lo, state_hi) = {
            let state = self.card.read(cx);
            (state.min_value(), state.max_value())
        };
        if (state_lo - lo).abs() > SLIDER_EPSILON || (state_hi - hi).abs() > SLIDER_EPSILON {
            self.card.update(cx, |state, cx| {
                *state = SliderState::new()
                    .max(hi)
                    .min(lo)
                    .step(CARD_STEP_PX as f32)
                    .default_value(value);
                cx.notify();
            });
        } else if (self.card.read(cx).value().start() - value).abs() > SLIDER_EPSILON {
            self.card
                .update(cx, |state, cx| state.set_value(value, window, cx));
        }
    }
}

const NO_PICTURE: &str = "Couldn't show the line or frame on the chosen display. Check the display in step 2, then try again.";

impl Render for HandMeasure {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let panel = self.open.clone().map(|open| {
            self.sync(&open, window, cx);
            self.panel(p, &open, cx)
        });
        div()
            .flex()
            .flex_col()
            .gap_3()
            .children(panel)
            .children(self.problem.clone().map(|problem| amber_alert(p, problem)))
    }
}

/// "123.4 cm (48.6 in) wide": a picture's width in both units a tech might think in.
pub(super) fn width_words(size_m: [f64; 2]) -> String {
    format!(
        "{:.1} cm ({:.1} in) wide",
        size_m[0] * 100.0,
        size_m[0] / 0.0254
    )
}

/// How a hand measurement compares with the size the display reported. The
/// flag is set when the gap is large enough to warn about.
pub(super) fn agreement_note(
    panel_size_m: Option<[f64; 2]>,
    size_m: [f64; 2],
) -> Option<(String, bool)> {
    let gap = reference::size_gap(size_m, panel_size_m?);
    let percent = gap * 100.0;
    Some(match reference::agreement(gap) {
        Agreement::Close => (
            format!("Within {percent:.1}% of what the TV reports."),
            false,
        ),
        Agreement::Differs => (
            format!(
                "{percent:.1}% from what the TV reports. A small difference is normal, especially if the TV cuts off the edges."
            ),
            false,
        ),
        Agreement::FarOff => (
            format!(
                "{percent:.0}% from what the TV reports. If the TV shows the whole picture, check the unit (in, cm or mm) and where you measured from."
            ),
            true,
        ),
    })
}

/// A rounded, bordered box for one state of the helper.
pub(super) fn frame(border: Rgba, bg: Rgba) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS_LG))
        .border_2()
        .border_color(border)
        .bg(bg)
        .p_4()
}

/// A numbered list of steps.
fn steps(p: &Palette, items: Vec<&'static str>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_base()
        .text_color(p.fg)
        .children(items.into_iter().enumerate().map(|(i, text)| {
            div()
                .flex()
                .gap_2()
                .child(
                    div()
                        .w(px(20.0))
                        .flex_shrink_0()
                        .child(format!("{}.", i + 1)),
                )
                .child(div().flex_1().min_w_0().child(text))
        }))
}

/// The invitation to measure by hand, with a button per method. `silent` makes
/// it a warning, for a display that gave no usable size.
pub(crate) fn prompt(
    p: &Palette,
    title: &'static str,
    detail: &'static str,
    silent: bool,
    open: impl Fn(Method, &mut App) + Clone + 'static,
) -> AnyElement {
    let (glyph, ink) = if silent {
        (Icon::Warning, p.warning_ink)
    } else {
        (Icon::Bulb, p.info_ink)
    };
    let (tape, card) = (open.clone(), open);
    frame(p.line, p.surface_alt)
        .gap_3()
        .child(
            div()
                .flex()
                .items_start()
                .gap_3()
                .child(div().flex_shrink_0().mt_0p5().child(icon(glyph, 24.0, ink)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.fg_strong)
                                .child(title),
                        )
                        .child(div().text_base().text_color(p.fg_muted).child(detail)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_3()
                .child(
                    button(
                        "helper-tape",
                        "Use a tape measure",
                        ButtonKind::Secondary,
                        p,
                    )
                    .on_click(move |_, _, cx| tape(Method::Tape, cx)),
                )
                .child(
                    button("helper-card", "Use a credit card", ButtonKind::Secondary, p)
                        .on_click(move |_, _, cx| card(Method::Card, cx)),
                ),
        )
        .child(
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("The tape measure is more accurate. The card is quicker."),
        )
        .into_any_element()
}

impl HandMeasure {
    fn panel(&self, p: &Palette, open: &Open, cx: &mut Context<Self>) -> AnyElement {
        let method = open.method;
        let reading = self.reading();
        let typed = !open.tape_text.trim().is_empty();
        let usable = matches!(reading, Some(Ok(_))) && (method == Method::Card || typed);
        let preview = match &reading {
            Some(Ok(r)) if method == Method::Card || typed => {
                let size = r.size_m(open.monitor.key.width, open.monitor.key.height);
                Some((width_words(size), agreement_note(self.panel_size_m, size)))
            }
            _ => None,
        };
        let error = match (&reading, method, typed) {
            (Some(Err(e)), Method::Tape, true) => Some(e.to_string()),
            _ => None,
        };

        let method_choice = segmented(
            p,
            "helper-method",
            [
                (Method::Tape, "Tape measure"),
                (Method::Card, "Credit card"),
            ]
            .into_iter()
            .map(|(option, label)| {
                (
                    SharedString::from(label),
                    option == method,
                    Box::new(cx.listener(move |this, _, _, cx| this.set_method(option, cx)))
                        as super::ui::Handler,
                )
            })
            .collect(),
            16.0,
        );
        let how = match method {
            Method::Tape => self.tape_steps(p, open, cx),
            Method::Card => self.card_steps(p, open, cx),
        };

        let preview = preview.map(|(width, note)| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_base()
                        .text_color(p.fg)
                        .child(format!("The picture is {width}.")),
                )
                .children(note.map(|(text, warn)| {
                    let line = div().child(text);
                    if warn {
                        line.text_base().text_color(p.warning_ink)
                    } else {
                        line.text_sm().text_color(p.fg_muted)
                    }
                }))
        });

        frame(with_alpha(p.accent_ink, 0.4), p.accent_soft)
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child("Measure the size by hand"),
                    )
                    .child(method_choice),
            )
            .child(how)
            .children(preview)
            .children(error.map(|error| div().text_base().text_color(p.danger_ink).child(error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        button("helper-use", "Use this size", ButtonKind::Primary, p)
                            .disabled(!usable)
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    )
                    .child(
                        button("helper-cancel", "Cancel", ButtonKind::Secondary, p)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
            .into_any_element()
    }

    fn tape_steps(&self, p: &Palette, open: &Open, cx: &mut Context<Self>) -> Div {
        let unit = open.tape_unit;
        let list = if open.covers {
            vec![
                "Select Show the line. A line with a tick at each end fills this window.",
                "Lay the tape along the line and read the length from the middle of one tick to the middle of the other. Press Escape to return.",
                "Enter the length you read.",
            ]
        } else {
            vec![
                "The display you chose shows a line with a tick at each end.",
                "Lay the tape along the line and read the length from the middle of one tick to the middle of the other.",
                "Enter the length you read.",
            ]
        };
        let units = segmented(
            p,
            "helper-unit",
            [
                (Unit::Inches, "in"),
                (Unit::Centimeters, "cm"),
                (Unit::Millimeters, "mm"),
            ]
            .into_iter()
            .map(|(option, label)| {
                (
                    SharedString::from(label),
                    option == unit,
                    Box::new(cx.listener(move |this, _, _, cx| this.set_tape_unit(option, cx)))
                        as super::ui::Handler,
                )
            })
            .collect(),
            12.0,
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(steps(p, list))
            .children(open.covers.then(|| {
                div().child(
                    button(
                        "helper-show-line",
                        "Show the line",
                        ButtonKind::Secondary,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.show_picture(cx))),
                )
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(div().w(px(160.0)).child(Input::new(&self.tape)))
                    .child(units),
            )
    }

    fn card_steps(&self, p: &Palette, open: &Open, cx: &mut Context<Self>) -> Div {
        let card_px = open.card_px;
        let list = if open.covers {
            vec![
                "Take any bank card, driver's licence or ID card.",
                "Select Show the frame. A white frame fills this window.",
                "Hold the card flat against the screen and look straight at it. Use the arrow keys to resize the frame until it matches the card. Page Up and Page Down resize it in bigger steps. Press Enter to return.",
            ]
        } else {
            vec![
                "Take any bank card, driver's licence or ID card.",
                "Hold it flat against the screen inside the white frame, and look straight at it.",
                "Move the slider until the frame matches the card exactly, with no dark gap and none of the frame covered.",
            ]
        };
        let width = div()
            .text_sm()
            .text_color(p.fg_muted)
            .child(format!("{card_px:.2} pixels wide"));
        let controls = if open.covers {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    button(
                        "helper-show-frame",
                        "Show the frame",
                        ButtonKind::Secondary,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.show_picture(cx))),
                )
                .child(width)
        } else {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    button("helper-smaller", "\u{2212}", ButtonKind::Secondary, p).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.set_card_px(card_px - CARD_STEP_PX, cx);
                        }),
                    ),
                )
                .child(
                    div()
                        .w(px(256.0))
                        .max_w_full()
                        .child(Slider::new(&self.card)),
                )
                .child(
                    button("helper-larger", "+", ButtonKind::Secondary, p).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.set_card_px(card_px + CARD_STEP_PX, cx);
                        },
                    )),
                )
                .child(width)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(steps(p, list))
            .child(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_given_in_both_units() {
        assert_eq!(width_words([1.0, 0.5]), "100.0 cm (39.4 in) wide");
    }
}

#[cfg(all(test, feature = "ui-automation"))]
mod ui_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{TestAppContext, WindowHandle};

    use super::*;

    /// A helper that measures the test display, with its picture beside the app's window.
    fn open_helper(cx: &mut TestAppContext) -> WindowHandle<HandMeasure> {
        crate::test_app::start(cx);
        let helper = cx.add_window(|window, cx| {
            let monitors = cx.new(MonitorSelection::new);
            HandMeasure::new(monitors, window, cx)
        });
        helper
            .update(cx, |helper, _, cx| {
                let monitor = helper.monitors.read(cx).selected_monitor().cloned();
                let monitor = monitor.expect("the test display");
                helper.open(Method::Tape, monitor, Target::default(), cx);
                helper.open.as_mut().expect("the helper is open").covers = false;
            })
            .expect("test window remains open");
        helper
    }

    #[gpui::test]
    fn a_picture_on_the_wrong_display_says_so(cx: &mut TestAppContext) {
        let helper = open_helper(cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = Rc::clone(&events);
        cx.update(|cx| {
            let helper = helper.entity(cx).expect("test window remains open");
            cx.subscribe(&helper, move |_, event: &HandMeasureEvent, _| {
                if let HandMeasureEvent::Stopped(loss) = event {
                    seen.borrow_mut().push(stopped_advice(*loss));
                }
            })
            .detach();
        });
        helper
            .update(cx, |helper, _, cx| {
                helper.on_lost(PatternLoss::WrongMonitor, cx);
                assert!(!helper.is_open());
            })
            .expect("test window remains open");
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [WRONG_MONITOR_ADVICE]);
    }

    #[gpui::test]
    fn a_problem_goes_away_with_the_display_it_is_about(cx: &mut TestAppContext) {
        let helper = open_helper(cx);
        helper
            .update(cx, |helper, _, cx| {
                helper.cancel(cx);
                helper.fail(NO_PICTURE, cx);
                assert!(helper.is_shown());
                // The problem was about another display than the one that is selected.
                helper.display.as_mut().expect("the test display").id = gpui::DisplayId::new(77);
                helper.monitors.update(cx, |_, cx| cx.notify());
            })
            .expect("test window remains open");
        cx.run_until_parked();
        helper
            .update(cx, |helper, _, cx| {
                assert!(!helper.is_shown());

                helper.fail(NO_PICTURE, cx);
                helper.cancel(cx);
                assert!(!helper.is_shown(), "leaving Setup clears it too");
            })
            .expect("test window remains open");
    }
}
