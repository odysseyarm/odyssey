//! Manual calibration: the tracker is held still on a series of targets drawn on the screen.
//!
//! The fit is saved as the screen's calibration and the tracker's zero. In sight-only mode it
//! calibrates just the tracker's sight offset against the display's saved calibration.

pub(crate) mod brightness;
mod guide;
mod hold;

use std::sync::Arc;

use futures::StreamExt as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    px,
};
use nalgebra::Point2;
use odyssey_autocalib::display;
use odyssey_autocalib::manual::{self, Fit, Quality};
use odyssey_autocalib::session::KnownSize;
use odyssey_hub_common::config::{self, MonitorKey};
use odyssey_hub_common::device::Device;
use odyssey_hub_server_interface::{MarkerPower as GroupPower, TrackingExposurePreset};
use tokio::sync::{mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use self::guide::guidance;
use self::hold::{Hold, MAX_GAP};
use crate::components::marker_power::marker_power_choice;
use crate::components::screen_picker::ScreenPicker;
use crate::components::sight_offset::{position as sight_position, sight_offset};
use crate::components::ui::{AlertKind, ButtonKind, alert, button, card, card_title, page};
use crate::components::wizard::{Icon, icon};
use crate::hub::{Hub, HubHandle};
use crate::runtime;
use crate::theme::{MOTION_FEEDBACK, palette};
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::hand_measure::{
    HandMeasure, HandMeasureEvent, Target, prompt,
};
use crate::views::calibrate::automatic::kind::Finding;
use crate::views::calibrate::automatic::pattern_window::{
    self, BrightnessView, PatternDisplay, PatternEvent, PatternLoss, PatternMode,
};
use crate::views::calibrate::automatic::reference::{self, Method, Unit};
use crate::views::calibrate::automatic::screens::{SCREEN_COUNT, screen_label};
use crate::views::device_label_in;
use crate::workspace::{Alignment, Workspace, WorkspaceHandle};

/// Screen diagonal assumed when the size is left empty, a typical TV.
const NOMINAL_DIAGONAL_MM: f64 = 1651.0;
/// Smallest saved sight offset the scale can be recovered from.
const MIN_SCALE_OFFSET_M: f64 = 0.03;
struct Session {
    device: Device,
    /// The sight offset entered before aiming, which the fit refines. `None` when none was used.
    sight: Option<[f64; 2]>,
    display: MonitorKey,
    size_m: [f64; 2],
    /// The size was guessed, so the fit is rescaled to the tracker's saved sight offset.
    guessed: bool,
    index: usize,
    fit: Option<Fit>,
}

/// What the capture task tells the target on the display about the aim in progress.
#[derive(Clone, PartialEq)]
struct AimState {
    index: usize,
    status: &'static str,
    progress: f32,
    /// Every spot the tracker sees, as fractions of its image, from the top left.
    spots: Vec<[f32; 2]>,
    /// How to move to fit all six markers in view, while they are not.
    guide: Option<String>,
    /// Position on the brightness scale, when the tracker lets the player change it.
    brightness: Option<usize>,
}

/// What the aim loop learns outside the reports it reads.
#[derive(Clone, Default)]
struct Live {
    spots: Vec<[f32; 2]>,
    brightness: Option<usize>,
    /// The position the tracker started at, before the player changed anything.
    started_at: Option<usize>,
}

impl AimState {
    fn new(index: usize, status: &'static str) -> Self {
        Self {
            index,
            status,
            progress: 0.0,
            spots: Vec::new(),
            guide: None,
            brightness: None,
        }
    }
}

/// Where the tracker's sight is, as the player chose it before aiming.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SightChoice {
    /// A tracker on the standard Picatinny rail of a handgun.
    Picatinny,
    /// An ATS aligned with the sight line, so the offset is zero.
    Boresighted,
    Measured,
}

impl SightChoice {
    /// The sight origin in the tracker's frame, in meters, for a preset.
    fn preset(self) -> Option<[f64; 2]> {
        match self {
            Self::Picatinny => {
                let origin = config::DEFAULT_SIGHT_ORIGIN;
                Some([f64::from(origin.x), f64::from(origin.y)])
            }
            Self::Boresighted => Some([0.0; 2]),
            Self::Measured => None,
        }
    }
}

/// The largest sight offset the fields accept, in millimeters.
const MAX_SIGHT_MM: f64 = 300.0;

/// The largest distance outside the display edge the markers may be set at, in millimeters.
const MAX_MARGIN_MM: f64 = 150.0;

pub(crate) struct ManualView {
    hub: Entity<Hub>,
    workspace: Entity<Workspace>,
    picker: Entity<ScreenPicker>,
    size: Entity<InputState>,
    /// The by-hand size measurement, for a display that reports no size or a wrong one.
    measure: Entity<HandMeasure>,
    /// The display whose EDID size was last read.
    size_source: Option<MonitorKey>,
    size_read: Option<Task<()>>,
    /// The prefilled field text and the exact size in meters it was rounded from.
    size_exact: Option<(String, [f64; 2])>,
    screen_id: u8,
    /// How the markers are wired; saved with the screen, and Low until the player says otherwise.
    marker_power: odyssey_common::MarkerPower,
    session: Option<Session>,
    sight: SightChoice,
    /// Millimeters the tracker sits below the sight, from the Measure it fields.
    sight_below: Entity<InputState>,
    /// Millimeters the markers sit outside the display edge they are snapped to, such as tape on the bezel.
    edge_margin: Entity<InputState>,
    /// Millimeters the tracker sits left of the sight, from the Measure it fields.
    sight_left: Entity<InputState>,
    /// The tracker already had a saved sight offset, which filled the fields.
    sight_saved: bool,
    /// The brightness the player ended on, when it differs from where the tracker started.
    used_brightness: Option<usize>,
    /// What the marker power's screen group has saved, read when the fit arrives.
    group_preset: Option<TrackingExposurePreset>,
    use_for_group: bool,
    /// The offset the tracker had saved when the page opened, in meters.
    saved_sight: Option<[f32; 2]>,
    sight_loaded_for: Option<[u8; 6]>,
    /// Keep the sight offset the fit found instead of the one entered.
    use_refined_sight: bool,
    pattern: Option<PatternDisplay>,
    placing: bool,
    saving: bool,
    /// Calibrates only the tracker's sight offset against the display's saved calibration.
    sight_only: bool,
    error: Option<String>,
    marker_light: Option<AbortOnDropHandle<()>>,
    capture: Option<Task<()>>,
    live: Option<Arc<watch::Sender<Live>>>,
    events: Option<Task<()>>,
}

impl ManualView {
    pub(crate) fn new(sight_only: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let monitors = workspace.read(cx).monitors.clone();
        let picker =
            cx.new(|cx| ScreenPicker::new(monitors.clone(), |p| card_title(p, "Display"), cx));
        let size = cx.new(|cx| InputState::new(window, cx).placeholder("65"));
        let measure = cx.new(|cx| HandMeasure::new(monitors.clone(), window, cx));
        cx.subscribe_in(&measure, window, |this, _, event, window, cx| match event {
            HandMeasureEvent::Applied(key, reading) => {
                let [width_m, height_m] = reading.size_m(key.width, key.height);
                let text = format!("{:.1}", width_m.hypot(height_m) / 0.0254);
                this.size
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
            HandMeasureEvent::Stopped => {
                this.error = Some(
                    "The line or frame was closed, so the measurement stopped. Start it again."
                        .into(),
                );
                cx.notify();
            }
        })
        .detach();
        cx.observe(&measure, |_, _, cx| cx.notify()).detach();
        let screen_id = monitors
            .read(cx)
            .selected_key()
            .and_then(|key| workspace.read(cx).calibrations.get(&key).copied())
            .unwrap_or(0);
        cx.observe_in(&monitors, window, |this, monitors, window, cx| {
            if this.session.is_none() {
                this.screen_id = monitors
                    .read(cx)
                    .selected_key()
                    .and_then(|key| this.workspace.read(cx).calibrations.get(&key).copied())
                    .unwrap_or(0);
                this.read_size(window, cx);
                cx.notify();
            }
        })
        .detach();
        cx.observe_in(&workspace, window, |this, _, window, cx| {
            this.load_sight(window, cx);
            cx.notify();
        })
        .detach();
        cx.observe_in(&hub, window, |this, _, window, cx| {
            this.load_sight(window, cx);
            cx.notify();
        })
        .detach();
        let sight_below = cx.new(|cx| InputState::new(window, cx).placeholder("64"));
        let sight_left = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let edge_margin = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        cx.on_release(Self::close_pattern).detach();
        let mut view = Self {
            hub,
            workspace,
            picker,
            size,
            measure,
            size_source: None,
            size_read: None,
            size_exact: None,
            screen_id,
            marker_power: odyssey_common::MarkerPower::default(),
            session: None,
            sight: SightChoice::Picatinny,
            sight_below,
            edge_margin,
            sight_left,
            sight_saved: false,
            used_brightness: None,
            group_preset: None,
            use_for_group: false,
            saved_sight: None,
            sight_loaded_for: None,
            use_refined_sight: true,
            pattern: None,
            placing: false,
            saving: false,
            sight_only,
            error: None,
            marker_light: None,
            capture: None,
            live: None,
            events: None,
        };
        view.read_size(window, cx);
        view
    }

    /// Fills the Measure it fields from the tracker's saved sight offset, once per tracker.
    fn load_sight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.selected(cx).cloned() else {
            return;
        };
        if self.sight_loaded_for == Some(device.uuid) {
            return;
        }
        let Some(client) = self.hub.read(cx).client() else {
            return;
        };
        self.sight_loaded_for = Some(device.uuid);
        self.sight_saved = false;
        self.saved_sight = None;
        let tracker = client.device(device);
        cx.spawn_in(window, async move |this, cx| {
            let stored = runtime::spawn(async move { tracker.sight_offset().await })
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            let _ = this.update_in(cx, |this, window, cx| {
                this.saved_sight = stored;
                if let (false, Some([x, y])) = (this.sight_only, stored) {
                    let mm =
                        |meters: f32| format!("{}", (f64::from(meters) * 10_000.0).round() / 10.0);
                    this.sight_saved = true;
                    this.sight = SightChoice::Measured;
                    this.sight_below
                        .update(cx, |input, cx| input.set_value(mm(-y), window, cx));
                    this.sight_left
                        .update(cx, |input, cx| input.set_value(mm(x), window, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// How far outside the display edge the markers sit, in meters. Empty means on the edge.
    fn chosen_margin(&self, cx: &App) -> Result<f64, String> {
        let text = self.edge_margin.read(cx).value();
        let text = text.trim();
        if text.is_empty() {
            return Ok(0.0);
        }
        text.parse::<f64>()
            .ok()
            .filter(|mm| (0.0..=MAX_MARGIN_MM).contains(mm))
            .map(|mm| mm / 1000.0)
            .ok_or_else(|| format!("Enter how far the markers sit outside the display edge in millimeters, from 0 to {MAX_MARGIN_MM}."))
    }

    /// The sight offset to refine, in meters, from the chosen preset or the typed millimeters.
    fn chosen_sight(&self, cx: &App) -> Result<[f64; 2], String> {
        if let Some(preset) = self.sight.preset() {
            return Ok(preset);
        }
        let field = |input: &Entity<InputState>| {
            input
                .read(cx)
                .value()
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|mm| mm.abs() <= MAX_SIGHT_MM)
        };
        match (field(&self.sight_left), field(&self.sight_below)) {
            (Some(left), Some(below)) => Ok([left / 1000.0, -below / 1000.0]),
            _ => Err(format!(
                "Enter the sight offset in millimeters, within {MAX_SIGHT_MM} of the sight. Use a negative number for above or right."
            )),
        }
    }

    /// Fills the diagonal from the display's saved calibration, else its EDID, unless the player
    /// typed one first.
    fn read_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.workspace.read(cx).monitors.read(cx).selected_key();
        if self.sight_only || key == self.size_source {
            return;
        }
        // A size entered for the previous display would be wrong for this one.
        self.size
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.size_source.clone_from(&key);
        self.size_exact = None;
        let Some(key) = key else { return };
        let saved = self.workspace.read(cx).calibrations.get(&key).copied();
        let read = runtime::spawn(async move {
            if let Some(id) = saved {
                let screens = config::screen_calibrations_async().await;
                let size = screens
                    .calibrations
                    .iter()
                    .find(|(found, _)| *found == id)
                    .and_then(|(_, screen)| manual::screen_size_m(screen));
                if let Some([width_m, height_m]) = size {
                    return Some([width_m, height_m]);
                }
            }
            let finding = tokio::task::spawn_blocking(move || {
                Finding::from_lookup(&display::lookup(
                    key.name.as_deref(),
                    (key.width, key.height),
                ))
            })
            .await
            .ok()?;
            match finding.known_size()? {
                KnownSize::Dimensions { width_m, height_m } => Some([width_m, height_m]),
                KnownSize::Diagonal { .. } => None,
            }
        });
        self.size_read = Some(cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(size_m)) = read.await else {
                return;
            };
            let text = format!("{:.1}", size_m[0].hypot(size_m[1]) / 0.0254);
            let _ = this.update_in(cx, |this, window, cx| {
                if this.size.read(cx).value().trim().is_empty() {
                    this.size_exact = Some((text.clone(), size_m));
                    this.size
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                }
            });
        }));
    }

    fn selected<'a>(&self, cx: &'a App) -> Option<&'a Device> {
        let uuid = self.workspace.read(cx).selected_device?;
        self.hub
            .read(cx)
            .devices
            .iter()
            .find(|d| d.uuid == uuid && d.events_connected)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let Some(device) = self.selected(cx).cloned() else {
            self.error = Some("Select a connected tracker.".into());
            return;
        };
        let Some(client) = self.hub.read(cx).client() else {
            self.error = Some("Reconnect the tracker and try again.".into());
            return;
        };
        // Only one picture may be up on the display at a time.
        self.measure.update(cx, HandMeasure::cancel);
        let monitors = self.workspace.read(cx).monitors.read(cx);
        let (Some(key), Some(display)) = (monitors.selected_key(), monitors.selected_display(cx))
        else {
            self.error = Some("Select a connected display.".into());
            return;
        };
        let aspect = f64::from(key.width) / f64::from(key.height);
        let mut guessed = false;
        let size_m = if self.sight_only {
            let Some(&id) = self.workspace.read(cx).calibrations.get(&key) else {
                self.error = Some("Calibrate this display first.".into());
                return;
            };
            self.screen_id = id;
            [0.0; 2]
        } else {
            let typed = self.size.read(cx).value().trim().to_owned();
            if typed.is_empty() {
                guessed = true;
                let width_mm = NOMINAL_DIAGONAL_MM * aspect / aspect.hypot(1.0);
                [width_mm * 0.001, width_mm * 0.001 / aspect]
            } else if let Some((text, exact)) = &self.size_exact
                && *text == typed
            {
                *exact
            } else {
                let diagonal_mm = reference::parse_length_mm(&typed, Unit::Inches).ok();
                let Some(diagonal_mm) = diagonal_mm.filter(|d| (254.0..=10_160.0).contains(d))
                else {
                    self.error = Some("Enter the screen size in inches, from 10 to 400.".into());
                    return;
                };
                let width_mm = diagonal_mm * aspect / aspect.hypot(1.0);
                [width_mm * 0.001, width_mm * 0.001 / aspect]
            }
        };
        let sight = if self.sight_only {
            None
        } else {
            match self.chosen_sight(cx) {
                Ok(sight) => Some(sight),
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            }
        };
        if !self.sight_only
            && let Err(error) = self.chosen_margin(cx)
        {
            self.error = Some(error);
            return;
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        let Some(pattern) = pattern_window::open(
            display,
            (key.width, key.height),
            odyssey_autocalib::pattern::Pattern::new(aspect),
            if self.sight_only {
                PatternMode::ManualAim {
                    index: 0,
                    sight_only: true,
                    status: "Aim at the dot".into(),
                    progress: 0.0,
                    spots: Vec::new(),
                    guide: None,
                    brightness: None,
                }
            } else {
                PatternMode::ManualPlacement
            },
            tx,
            cx,
        ) else {
            self.error = Some("Could not open the target on the selected display.".into());
            return;
        };
        let id = self.screen_id;
        self.marker_light = Some(AbortOnDropHandle::new(runtime::spawn(async move {
            match client.hold_markers(id).await {
                Ok(_hold) => std::future::pending::<()>().await,
                Err(error) => tracing::warn!(%error, "Could not light the marker board"),
            }
        })));
        self.events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
            if this.update(cx, |this, cx| match event {
                PatternEvent::Capture => this.start_aiming(cx),
                PatternEvent::Lost(loss) => {
                    this.reset(cx);
                    if loss == PatternLoss::WrongMonitor {
                        this.error = Some("The target opened on another display. Check window placement and try again.".into());
                    }
                }
                PatternEvent::Nudge(_) => {}
                PatternEvent::Brightness(step) => this.change_brightness(step, cx),
            }).is_err() {
                break;
            }
            }
        }));
        if !self.sight_only {
            let slot = self.screen_id;
            let read = runtime::spawn(async move {
                config::screen_calibrations_async()
                    .await
                    .calibrations
                    .into_iter()
                    .find_map(|(id, screen)| (id == slot).then_some(screen))
            });
            cx.spawn(async move |this, cx| {
                let Ok(Some(screen)) = read.await else { return };
                let ticks = screen.object_points.map(|p| {
                    let uv = screen.homography.transform_point(&Point2::new(p.x, p.y));
                    [
                        f64::from(uv.x).clamp(0.0, 1.0),
                        f64::from(uv.y).clamp(0.0, 1.0),
                    ]
                });
                let _ = this.update(cx, |this, cx| {
                    if let Some(pattern) = &this.pattern {
                        pattern.place_markers(ticks, cx);
                    }
                });
            })
            .detach();
        }
        self.pattern = Some(pattern);
        self.placing = !self.sight_only;
        self.error = None;
        self.use_refined_sight = true;
        self.used_brightness = None;
        self.group_preset = None;
        self.use_for_group = false;
        self.session = Some(Session {
            device,
            sight,
            display: key,
            size_m,
            guessed,
            index: 0,
            fit: None,
        });
        if self.sight_only {
            self.start_aiming(cx);
        }
    }

    fn open_measure(&mut self, method: Method, cx: &mut Context<Self>) {
        let Some(key) = self.workspace.read(cx).monitors.read(cx).selected_key() else {
            self.error = Some("Select a connected display.".into());
            cx.notify();
            return;
        };
        self.error = None;
        self.measure.update(cx, |measure, cx| {
            measure.open(method, key, Target::default(), cx);
        });
    }

    fn start_aiming(&mut self, cx: &mut Context<Self>) {
        let Some(pattern) = &self.pattern else { return };
        if self.capture.is_some() {
            return;
        }
        let ticks = if self.sight_only {
            manual::TICKS
        } else if let Some(positions) = pattern.marker_positions(cx) {
            positions
        } else {
            self.error = Some("Check the marker layout on the selected display.".into());
            cx.notify();
            return;
        };
        cx.notify();
        self.error = None;
        self.placing = false;
        let Some(session) = &self.session else { return };
        let Some(client) = self.hub.read(cx).client() else {
            self.reset(cx);
            self.error = Some("Reconnect the tracker and try again.".into());
            return;
        };
        let tracker = client.device(session.device.clone());
        let (sight_only, id, size_m, guessed) = (
            self.sight_only,
            self.screen_id,
            session.size_m,
            session.guessed,
        );
        let entered_sight = session.sight.filter(|_| !session.guessed);
        let margin = self.chosen_margin(cx).unwrap_or(0.0);
        let live = Arc::new(watch::Sender::new(Live::default()));
        self.live = Some(Arc::clone(&live));
        let (tx, mut rx) = watch::channel(AimState::new(0, "Aim at the dot"));
        let pending = AbortOnDropHandle::new(runtime::spawn(async move {
            let screen = if sight_only {
                Some(
                    config::screen_calibrations_async()
                        .await
                        .calibrations
                        .into_iter()
                        .find_map(|(saved, screen)| (saved == id).then_some(screen))
                        .ok_or("Calibrate this display first.")?,
                )
            } else {
                None
            };
            let saved = if guessed {
                let origin = tracker
                    .sight_offset()
                    .await
                    .map_err(|e| e.to_string())?
                    .map(|[x, y]| f64::from(x.hypot(y)))
                    .filter(|d| *d >= MIN_SCALE_OFFSET_M)
                    .ok_or("Enter the screen size in inches. Leaving it empty needs a saved sight offset of at least 3 cm.")?;
                Some(origin)
            } else {
                None
            };
            // The player may tune brightness during the aims. The tracker gets its own setting
            // back when the hold drops. Firmware without fixed exposure just has no control.
            let exposure = match tracker.hold_calibration_exposure().await {
                Ok((hold, exposure_us, gain)) => {
                    live.send_modify(|live| {
                        let rung = brightness::nearest(exposure_us, gain);
                        live.brightness = Some(rung);
                        live.started_at = Some(rung);
                    });
                    Some(hold)
                }
                Err(error) => {
                    tracing::info!(%error, "Brightness control is unavailable for this tracker");
                    None
                }
            };
            if let Ok(mut view) = tracker.subscribe_marker_view().await {
                let live = Arc::clone(&live);
                runtime::spawn(async move {
                    while let Some(Ok(spots)) = view.next().await {
                        live.send_modify(|live| live.spots = spots);
                    }
                });
            }
            let ticks = ticks.map(Point2::from);
            let layout = match &screen {
                Some(screen) => screen.object_points.map(|p| p.xy().cast::<f64>()),
                None => ticks.map(|p| Point2::new(p.x * size_m[0], p.y * size_m[1])),
            };
            let mut frames = tracker.subscribe_aims().await.map_err(|e| e.to_string())?;
            let total = aim(sight_only, 0).total;
            let mut samples = Vec::with_capacity(total);
            let mut hold = Hold::default();
            for index in 0..total {
                let step = aim(sight_only, index);
                loop {
                    let frame = match tokio::time::timeout(MAX_GAP, frames.next()).await {
                        Ok(Some(result)) => result.map_err(|e| e.to_string())?,
                        Ok(None) => {
                            return Err(
                                "Tracker disconnected. Reconnect it and try again.".to_owned()
                            );
                        }
                        Err(_) => None,
                    };
                    let update = hold.observe(&step, &layout, frame, std::time::Instant::now());
                    let Live {
                        spots, brightness, ..
                    } = live.borrow().clone();
                    let state = AimState {
                        index,
                        status: update.status,
                        progress: update.progress,
                        guide: guidance(&spots),
                        spots,
                        brightness,
                    };
                    tx.send_if_modified(|previous| {
                        if *previous == state {
                            return false;
                        }
                        *previous = state;
                        true
                    });
                    if let Some(sample) = update.sample {
                        samples.push(sample);
                        tokio::time::sleep(MOTION_FEEDBACK).await;
                        break;
                    }
                }
            }
            drop(frames);
            drop(exposure);
            drop(tx);
            let fit = match screen {
                Some(screen) => manual::solve_sight(&screen, &samples),
                None => manual::solve(size_m, ticks, entered_sight, margin, &samples),
            }
            .map_err(|e| e.to_string())?;
            match saved {
                Some(saved) => {
                    let fitted = f64::from(fit.zero.translation.vector.xy().norm());
                    if fitted < 1e-3 {
                        return Err(
                            "Could not tell the screen size. Enter it in inches.".to_owned()
                        );
                    }
                    Ok(fit.rescaled((saved / fitted) as f32))
                }
                None => Ok(fit),
            }
        }));
        self.capture = Some(cx.spawn(async move |this, cx| {
            while rx.changed().await.is_ok() {
                let AimState {
                    index,
                    status,
                    progress,
                    spots,
                    guide,
                    brightness,
                } = rx.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        if let Some(pattern) = &this.pattern {
                            pattern.show(
                                PatternMode::ManualAim {
                                    index,
                                    sight_only,
                                    status: status.into(),
                                    progress,
                                    spots,
                                    guide: guide.map(Into::into),
                                    brightness: brightness.map(|level| BrightnessView {
                                        level,
                                        levels: brightness::LADDER.len(),
                                        label: brightness::label(level).into(),
                                    }),
                                },
                                cx,
                            );
                        }
                        if let Some(session) = &mut this.session
                            && session.index != index
                        {
                            session.index = index;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.close_pattern(cx);
                cx.notify();
            });
            let result = pending.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.capture = None;
                match result {
                    Ok(fit) => {
                        if let Some(session) = &mut this.session {
                            session.fit = Some(fit);
                        }
                        this.read_group_preset(cx);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    /// Remembers a changed brightness and reads the preset its screen group has, so the result
    /// page can offer the new brightness to the group.
    fn read_group_preset(&mut self, cx: &mut Context<Self>) {
        let (Some(live), Some(session), Some(client), false) = (
            self.live.clone(),
            &self.session,
            self.hub.read(cx).client(),
            self.sight_only,
        ) else {
            return;
        };
        let Live {
            brightness: Some(used),
            started_at: Some(started),
            ..
        } = *live.borrow()
        else {
            return;
        };
        if used == started {
            return;
        }
        self.used_brightness = Some(used);
        let power = match self.marker_power {
            odyssey_common::MarkerPower::Low => GroupPower::Low,
            odyssey_common::MarkerPower::High => GroupPower::High,
        };
        let tracker = client.device(session.device.clone());
        let read = runtime::spawn(async move {
            let mut updates = tracker.subscribe_screen_groups().await.ok()?;
            let reply = updates.next().await?.ok()?;
            reply
                .groups
                .into_iter()
                .find(|g| g.power == i32::from(power))?
                .preset
        });
        cx.spawn(async move |this, cx| {
            let preset = read.await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                this.group_preset = preset;
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves the tracker `step` rungs along the brightness scale.
    fn change_brightness(&mut self, step: i32, cx: &mut Context<Self>) {
        let (Some(live), Some(session), Some(client)) =
            (self.live.clone(), &self.session, self.hub.read(cx).client())
        else {
            return;
        };
        let Some(before) = live.borrow().brightness else {
            return;
        };
        let last = brightness::LADDER.len() - 1;
        let next = before.saturating_add_signed(step as isize).min(last);
        if next == before {
            return;
        }
        live.send_modify(|live| live.brightness = Some(next));
        let tracker = client.device(session.device.clone());
        let (exposure_us, gain) = brightness::LADDER[next];
        runtime::spawn(async move {
            if let Err(error) = tracker.set_calibration_exposure(exposure_us, gain).await {
                tracing::warn!(%error, "The tracker did not take the brightness change");
                // Keep the position of the last setting the tracker took.
                live.send_modify(|live| {
                    if live.brightness == Some(next) {
                        live.brightness = Some(before);
                    }
                });
            }
        });
    }

    fn close_pattern(&mut self, cx: &mut App) {
        self.events = None;
        self.marker_light = None;
        if let Some(pattern) = self.pattern.take() {
            pattern.close(cx);
        }
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.close_pattern(cx);
        self.capture = None;
        self.session = None;
        self.error = None;
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let Some(fit) = &session.fit else { return };
        if self.saving {
            return;
        }
        cx.notify();
        let Some(client) = self.hub.read(cx).client() else {
            self.error = Some("Reconnect the tracker before saving.".into());
            return;
        };
        let uuid = session.device.uuid;
        let tracker = client.device(session.device.clone());
        let key = session.display.clone();
        let screen_id = self.screen_id;
        let writer = cx.global::<UiStateWriter>().clone();
        let mut fit = fit.clone();
        let old = if self.sight_only {
            self.saved_sight.map(|[x, y]| [f64::from(x), f64::from(y)])
        } else {
            session.sight
        };
        if let (false, Some([x, y])) = (self.use_refined_sight, old) {
            fit.zero.translation = nalgebra::Translation3::new(x as f32, y as f32, 0.0);
        }
        fit.screen.marker_power = self.marker_power;
        let sight_only = self.sight_only;
        let group = self
            .use_for_group
            .then_some(self.used_brightness)
            .flatten()
            .filter(|_| !sight_only)
            .map(|rung| {
                let (exposure_us, gain) = brightness::LADDER[rung];
                let power = match self.marker_power {
                    odyssey_common::MarkerPower::Low => GroupPower::Low,
                    odyssey_common::MarkerPower::High => GroupPower::High,
                };
                (
                    power,
                    TrackingExposurePreset {
                        exposure_us: u32::from(exposure_us),
                        gain: u32::from(gain),
                    },
                )
            });
        self.saving = true;
        self.error = None;
        let pending = runtime::spawn(async move {
            if sight_only {
                return tracker.save_sight_offset(screen_id, &fit.zero).await;
            }
            tracker
                .save_aim_calibration(screen_id, &fit.screen, &fit.zero)
                .await?;
            if let Err(error) = writer
                .update(move |state| state.remember_calibration_screen(key, screen_id))
                .await
            {
                tracing::warn!("Could not remember the calibrated display: {error:?}");
            }
            if let Some((power, preset)) = group
                && let Err(error) = tracker.activate_screen_group(power, Some(preset)).await
            {
                tracing::warn!(%error, "Could not save the brightness for the screen group");
            }
            Ok::<_, odyssey_hub_client::client::RpcError>(())
        });
        cx.spawn(async move |this, cx| {
            let result = pending
                .await
                .map_err(|e| e.to_string())
                .and_then(|result| result.map_err(|e| e.to_string()));
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.workspace
                            .update(cx, |w, cx| w.set_alignment(uuid, Alignment::Saved, cx));
                        cx.defer(crate::shell::finish_calibration);
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ManualView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &palette(cx);
        let mut body = div().flex().flex_col().gap_4();
        if let Some(session) = &self.session {
            let name = format!(
                "{} · {}",
                screen_label(self.screen_id),
                device_label_in(&session.device, &self.hub.read(cx).devices)
            );
            let mut panel = card(p).gap_3().child(card_title(p, name));
            if self.pattern.is_some() {
                let index = session.index;
                let step = aim(self.sight_only, index);
                panel = panel.child(if self.placing {
                    "Match the six guides on the display. Turn off other markers.".to_owned()
                } else {
                    format!(
                        "Aim {} of {} · {} · {}",
                        index + 1,
                        step.total,
                        step.distance,
                        target_place(step.target)
                    )
                });
                if self.placing {
                    panel = panel.child(
                        button(
                            "manual-start-aiming",
                            "Start aiming",
                            ButtonKind::Primary,
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.start_aiming(cx))),
                    );
                }
            } else if let Some(fit) = &session.fit {
                let origin = fit.zero.translation.vector;
                let (check, note, accept) = if self.sight_only {
                    (
                        format!("Check aim: {:.1} mm off target", fit.validation_mm),
                        "Saving replaces this tracker's sight offset and zero. The screen calibration stays the same.",
                        "Save sight offset",
                    )
                } else {
                    (
                        format!("Check error across three aims: {:.1} mm", fit.validation_mm),
                        "Saving replaces this screen for all trackers and the zero for this tracker only. Other trackers may need to be zeroed again.",
                        "Save screen and zero",
                    )
                };
                let quality = match fit.quality {
                    Quality::Good => "Quality: Good. Save it.",
                    Quality::Acceptable => {
                        "Quality: Acceptable. It will aim well enough. Repeat it with steadier holds and different distances if you want it tighter."
                    }
                    Quality::VeryPoor => {
                        "Quality: Very poor. You can save it, but it will probably aim far off. That is expected if you eyeballed the aims. Repeat it with steady holds and all six markers in view for a usable result."
                    }
                    Quality::Poor => {
                        "Quality: Poor. You can save it, but it may aim off. Repeat it with steadier holds, different distances, and all six markers in view."
                    }
                };
                let refined = [origin.x, origin.y];
                let entered = if self.sight_only {
                    self.saved_sight.map(|[x, y]| [f64::from(x), f64::from(y)])
                } else {
                    None
                };
                let shift = entered.map(|[x, y]| {
                    1000.0 * (f64::from(refined[0]) - x).hypot(f64::from(refined[1]) - y)
                });
                let shown = match entered {
                    Some([x, y]) if !self.use_refined_sight => [x as f32, y as f32],
                    _ => refined,
                };
                let group_choice = self.used_brightness.zip(self.group_preset.as_ref()).and_then(|(rung, saved)| {
                    let (exposure_us, gain) = brightness::LADDER[rung];
                    (saved.exposure_us != u32::from(exposure_us) || saved.gain != u32::from(gain))
                        .then(|| {
                            let power = match self.marker_power {
                                odyssey_common::MarkerPower::Low => "Low power",
                                odyssey_common::MarkerPower::High => "High power",
                            };
                            (
                                format!(
                                    "You used {exposure_us} µs, gain {gain}. The {power} group has {} µs, gain {}.",
                                    saved.exposure_us, saved.gain
                                ),
                                format!("Also use this brightness for the {power} group"),
                            )
                        })
                });
                panel = panel
                    .child(check)
                    .child(quality)
                    .children(group_choice.map(|(text, label)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(text)
                            .child(
                                Checkbox::new("manual-use-for-group")
                                    .label(label)
                                    .checked(self.use_for_group)
                                    .on_click(cx.listener(|this, checked, _, cx| {
                                        this.use_for_group = *checked;
                                        cx.notify();
                                    })),
                            )
                    }))
                    .child(sight_offset(p, Some(shown)))
                    .children(entered.zip(shift).map(|([x, y], shift)| {
                        let (across, height) = sight_position([x as f32, y as f32]);
                        let (found_across, found_height) = sight_position(refined);
                        let had = if self.sight_only { "The tracker had" } else { "You entered" };
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(format!(
                                "{had} {height} and {across}. The fit found {found_height} and {found_across}, {shift:.0} mm away. A move of a few centimeters is normal."
                            ))
                            .child(
                                Checkbox::new("manual-use-refined-sight")
                                    .label("Save the sight offset the fit found")
                                    .checked(self.use_refined_sight)
                                    .on_click(cx.listener(|this, checked, _, cx| {
                                        this.use_refined_sight = *checked;
                                        cx.notify();
                                    })),
                            )
                    }))
                    .child(note)
                    .child(
                        button(
                            "manual-accept",
                            if self.saving { "Saving…" } else { accept },
                            ButtonKind::Primary,
                            p,
                        )
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    );
            } else if self.capture.is_some() {
                panel = panel.child("Checking your aims…");
            }
            body = body.child(panel).child(
                button("manual-retry", "Start over", ButtonKind::Secondary, p)
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.reset(cx))),
            );
        } else {
            let screens = (0..SCREEN_COUNT).map(|i| {
                let id = i as u8;
                button(
                    ("manual-screen", i),
                    screen_label(id),
                    if self.screen_id == id {
                        ButtonKind::Selected
                    } else {
                        ButtonKind::Secondary
                    },
                    p,
                )
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.screen_id = id;
                    cx.notify();
                }))
            });
            let selected = self.workspace.read(cx).selected_device;
            let mut trackers = card(p).gap_2().child(card_title(p, "Tracker"));
            let mut found = false;
            for (i, device) in self
                .hub
                .read(cx)
                .devices
                .iter()
                .filter(|d| d.events_connected)
                .enumerate()
            {
                found = true;
                let uuid = device.uuid;
                trackers = trackers.child(
                    button(
                        ("manual-device", i),
                        device_label_in(device, &self.hub.read(cx).devices),
                        if selected == Some(uuid) {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.workspace.update(cx, |w, cx| w.select_device(uuid, cx));
                    })),
                );
            }
            if !found {
                trackers = trackers.child("Connect an ATS tracker to start.");
            }
            body = body.child(self.picker.clone());
            if !self.sight_only {
                body = body
                    .child(card(p).gap_3()
                        .child(card_title(p, "Screen"))
                        .child(div().flex().flex_wrap().gap_2().children(screens)))
                    .child(card(p).gap_3()
                        .child(card_title(p, "How are the markers powered?"))
                        .child(marker_power_choice(p, self.marker_power, {
                            let view = cx.entity();
                            move |power, cx| {
                                view.update(cx, |this, cx| {
                                    this.marker_power = power;
                                    cx.notify();
                                });
                            }
                        })))
                    .child(card(p).gap_3()
                        .child(card_title(p, "Screen size"))
                        .child(div().flex().items_center().gap_4()
                            .child(icon(Icon::ScreenSize, 64.0, p.fg_muted))
                            .child(div().flex_1().min_w_0().flex().flex_col().gap_2()
                                .child("Inches, corner to corner, as listed on the box. If the display reports its size, Desktop fills it in. You can leave it empty once the tracker has a saved sight offset. Use a flat, upright display.")
                                .child(div().w(px(200.)).child(Input::new(&self.size)))))
                        .children(
                            (!self.measure.read(cx).is_open()).then(|| {
                                let view = cx.entity();
                                prompt(
                                    p,
                                    "Measure the size by hand",
                                    "Use this when the display reports no size or the number looks wrong. Measure the screen with a tape measure or a credit card. It takes about a minute.",
                                    false,
                                    move |method, cx| {
                                        view.update(cx, |this, cx| this.open_measure(method, cx));
                                    },
                                )
                            }),
                        )
                        .children(self.measure.read(cx).is_shown().then(|| self.measure.clone())));
            }
            let workspace = self.workspace.read(cx);
            let calibrated = workspace
                .monitors
                .read(cx)
                .selected_key()
                .is_some_and(|key| workspace.calibrations.contains_key(&key));
            let (steps, start) = if self.sight_only {
                (
                    "Aim at the center from five positions. Hold steady until the ring fills. No shots needed. The result is better if you stand at a different distance for each aim.",
                    "Start aiming",
                )
            } else {
                (
                    "Place six markers, then follow 15 targets. Hold steady until each ring fills. No shots needed. The result is better if you stand at a different distance for each target.",
                    "Show marker positions",
                )
            };
            let sight_stage = (!self.sight_only).then(|| {
                let choice = |id: &'static str, label: &'static str, which: SightChoice| {
                    button(
                        id,
                        label,
                        if self.sight == which {
                            ButtonKind::Selected
                        } else {
                            ButtonKind::Secondary
                        },
                        p,
                    )
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sight = which;
                        cx.notify();
                    }))
                };
                let mut stage = card(p)
                    .gap_2()
                    .child(card_title(p, "Where is the sight?"))
                    .child("Tell Odyssey where the tracker sits relative to your sight. The calibration holds it fixed, because a sight offset the fit chooses can trade against the marker positions and come out wrong. It is used when you enter the screen size.")
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(choice("sight-picatinny", "Picatinny rail, handgun", SightChoice::Picatinny))
                            .child(choice("sight-boresight", "ATS boresighted", SightChoice::Boresighted))
                            .child(choice("sight-measured", "Measure it", SightChoice::Measured)),
                    );
                if let Some(preset) = self.sight.preset() {
                    let (across, height) = sight_position([preset[0] as f32, preset[1] as f32]);
                    stage = stage.child(format!("{height}. {across}."));
                } else {
                    stage = stage
                        .children(self.sight_saved.then_some(
                            "Filled in from the sight offset saved on this tracker.",
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child("Below the sight (mm)")
                                        .child(div().w(px(140.)).child(Input::new(&self.sight_below))),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child("Left of the sight (mm)")
                                        .child(div().w(px(140.)).child(Input::new(&self.sight_left))),
                                ),
                        )
                        .child("Measure from the middle of the tracker to the sight line. Use a negative number for above or right.");
                }
                stage
            });
            body = body
                .child(crate::components::ui::experimental(
                    p,
                    "Manual calibration is still being tested. Its result is graded, and a Poor or Very poor result may aim off. Check it against a target before you rely on it.",
                ))
                .child(trackers)
                .children(sight_stage)
                .children((!self.sight_only).then(|| {
                    card(p)
                        .gap_2()
                        .child(card_title(p, "Marker placement"))
                        .child("If the markers are taped outside the display, such as on the bezel, enter how far past the edge they sit. Leave it empty when they are on the edge itself.")
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child("Outside the display edge (mm)")
                                .child(div().w(px(140.)).child(Input::new(&self.edge_margin))),
                        )
                }))
                .child(steps)
                .child(
                button("manual-start", start, ButtonKind::Primary, p)
                    .disabled(self.selected(cx).is_none() || (self.sight_only && !calibrated))
                    .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            );
            if self.sight_only && !calibrated {
                body = body.child("Calibrate this display before calibrating the sight offset.");
            }
        }
        if let Some(error) = &self.error {
            body = body.child(alert(AlertKind::Danger, p, error.clone()));
        }
        body = body.child(
            button("manual-cancel", "Cancel", ButtonKind::Ghost, p)
                .disabled(self.saving)
                .on_click(|_, _, cx| cx.defer(crate::shell::finish_calibration)),
        );
        div()
            .id("calibrate-manual")
            .size_full()
            .overflow_y_scroll()
            .text_color(p.fg)
            .child(page(
                p,
                if self.sight_only {
                    "Calibrate sight offset"
                } else {
                    "Manual screen calibration"
                },
                Some(if self.sight_only {
                    "Measure where the tracker sits relative to your sights on a calibrated display.".into()
                } else {
                    "Calibrate the display and zero one tracker without a depth camera.".into()
                }),
                [body.into_any_element()],
            ))
    }
}

pub(crate) struct Aim {
    pub(crate) target: [f64; 2],
    pub(crate) distance: &'static str,
    pub(crate) tilt: i8,
    pub(crate) total: usize,
    pub(crate) check: bool,
}

/// Where the dot is on the screen, in words: "Top left corner", "Left edge", "Center".
pub(crate) fn target_place([x, y]: [f64; 2]) -> &'static str {
    const EDGE: f64 = 0.3;
    let column = if x < EDGE {
        0
    } else if x > 1.0 - EDGE {
        2
    } else {
        1
    };
    let row = if y < EDGE {
        0
    } else if y > 1.0 - EDGE {
        2
    } else {
        1
    };
    match (row, column) {
        (0, 0) => "Top left corner",
        (0, 1) => "Top edge",
        (0, 2) => "Top right corner",
        (1, 0) => "Left edge",
        (1, 1) => "Center",
        (1, 2) => "Right edge",
        (2, 0) => "Bottom left corner",
        (2, 1) => "Bottom edge",
        _ => "Bottom right corner",
    }
}

pub(crate) fn aim(sight_only: bool, index: usize) -> Aim {
    const SIGHT: [(&str, i8); manual::SIGHT_AIMS] = [
        ("Near", 0),
        ("Far", 0),
        ("Midway", -25),
        ("Midway", 25),
        ("Midway", 0),
    ];
    const SCREEN: [(&str, i8); manual::TARGETS.len()] = [
        ("Near", -25),
        ("Midway", 25),
        ("Far", 0),
        ("Far", 25),
        ("Near", -25),
        ("Midway", 25),
        ("Near", 0),
        ("Far", -25),
        ("Midway", 0),
        ("Far", -25),
        ("Near", 25),
        ("Midway", -25),
        ("Far", 25),
        ("Near", -25),
        ("Midway", 0),
    ];
    let (target, (distance, tilt), total, check) = if sight_only {
        (
            [0.5, 0.5],
            SIGHT[index],
            SIGHT.len(),
            index == SIGHT.len() - 1,
        )
    } else {
        (
            manual::TARGETS[index],
            SCREEN[index],
            SCREEN.len(),
            index >= SCREEN.len() - 3,
        )
    };
    Aim {
        target,
        distance,
        tilt,
        total,
        check,
    }
}
