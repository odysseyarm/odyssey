//! Manual calibration: the tracker is held still on a series of targets drawn on the screen.
//!
//! Saving the tracker's zero along with the screen calibration is optional.

pub(crate) mod brightness;
mod guide;
mod hold;

use std::sync::Arc;

use futures::StreamExt as _;
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputState};
use gpui::{
    AnyElement, App, AppContext as _, Context, DisplayId, Div, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Task, Window,
    div, px,
};
use nalgebra::Point2;
use odyssey_autocalib::manual::{self, Fit, Quality};
use odyssey_autocalib::session::KnownSize;
use odyssey_autocalib::solve::METERS_PER_INCH;
use odyssey_common::MarkerPower;
use odyssey_hub_common::config::{self, MonitorKey};
use odyssey_hub_common::device::Device;
use odyssey_hub_server_interface::{ScreenGroup, TrackingExposurePreset};
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

use self::brightness::Brightness;
use self::guide::guidance;
use self::hold::{Hold, MAX_GAP};
use crate::components::marker_power::marker_power_choice;
use crate::components::screen_picker::{MonitorInfo, ScreenPicker};
use crate::components::scroll::scroll_area;
use crate::components::sight_offset::{
    field_text, parse_origin, position as sight_position, presets,
};
use crate::components::ui::{
    AlertKind, ButtonKind, alert, button, card, card_title, experimental, page,
};
use crate::components::wizard::{Icon, icon};
use crate::hub::{Hub, HubHandle};
use crate::runtime;
use crate::screen_groups::{ScreenGroups, new_place, power_of};
use crate::theme::{MOTION_FEEDBACK, Palette, palette};
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::hand_measure::{
    HandMeasure, HandMeasureEvent, Target, WRONG_MONITOR_ADVICE, prompt, stopped_advice,
};
use crate::views::calibrate::automatic::kind::Finding;
use crate::views::calibrate::automatic::pattern_window::{
    BrightnessView, PatternEvent, PatternLoss, PatternMode, PatternSlot,
};
use crate::views::calibrate::automatic::reference::{self, Method, Unit};
use crate::views::calibrate::automatic::screens::{
    SCREEN_COUNT, default_power, high_power_screens, read_saved_screens, replaces_note,
    screen_label,
};
use crate::views::calibrate::automatic::settings::MANUAL_DIAGONAL_RANGE_IN;
use crate::views::calibrate::screen_number_picker::screen_number_picker;
use crate::views::device_label_in;
use crate::workspace::{Alignment, Workspace, WorkspaceHandle};

/// The aims that the screen is fitted to. The others check it.
const FITTED_AIMS: usize = manual::TARGETS.len() - manual::CHECKS;
/// Screen diagonal assumed when the size is left empty, a typical TV.
const NOMINAL_DIAGONAL_IN: f64 = 65.0;
/// Smallest measured sight offset the scale can be recovered from.
const MIN_SCALE_OFFSET_M: f64 = 0.03;
struct Session {
    device: Device,
    /// The sight offset the player chose, in meters, held fixed by the fit.
    sight: [f64; 2],
    display: MonitorInfo,
    size_m: [f64; 2],
    /// The screen size needs to be inferred from the measured sight offset.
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
    /// Known once the tracker lets the player change it.
    brightness: Option<Brightness>,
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
#[derive(Clone, Copy, PartialEq)]
enum SightChoice {
    /// The sight origin of one of the [`presets`], in meters.
    Preset([f32; 2]),
    Measured,
}

impl SightChoice {
    /// What is chosen until the player says otherwise: the standard rail of a handgun.
    fn assumed() -> Self {
        Self::Preset(config::DEFAULT_SIGHT_ORIGIN.xy().into())
    }
}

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
    size_source: Option<(DisplayId, MonitorKey)>,
    size_read: Option<Task<()>>,
    /// The prefilled field text and the exact size in meters it was rounded from.
    size_exact: Option<(String, [f64; 2])>,
    screen_id: u8,
    /// Which screens already have a calibration, and which of those have high-power markers.
    saved: [bool; SCREEN_COUNT],
    high_power: [bool; SCREEN_COUNT],
    /// The player's answer to how the markers are wired; until then the screen keeps its own.
    power_choice: Option<MarkerPower>,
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
    screen_groups: Entity<ScreenGroups>,
    use_for_group: bool,
    /// The tracker that the sight offset above is about.
    sight_tracker: Option<[u8; 6]>,
    /// Reads the offset that this tracker has saved. `None` until then, and after a failed read, so
    /// that the next change tries again.
    sight_read: Option<Task<()>>,
    pattern: PatternSlot<Self>,
    /// Puts the markers of the saved calibration on `pattern`.
    saved_layout: Option<Task<()>>,
    placing: bool,
    saving: bool,
    error: Option<String>,
    marker_light: Option<AbortOnDropHandle<()>>,
    capture: Option<Task<()>>,
    live: Option<Arc<watch::Sender<Live>>>,
}

impl ManualView {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        let monitors = workspace.read(cx).monitors.clone();
        let picker = cx.new(|cx| {
            ScreenPicker::new(monitors.clone(), |p| card_title(p, "1. Which display?"), cx)
        });
        let size =
            cx.new(|cx| InputState::new(window, cx).placeholder(NOMINAL_DIAGONAL_IN.to_string()));
        let measure = cx.new(|cx| HandMeasure::new(monitors.clone(), window, cx));
        cx.subscribe_in(&measure, window, |this, _, event, window, cx| match event {
            HandMeasureEvent::Applied(monitor, reading) => {
                let text = diagonal_text(reading.size_m(monitor.key.width, monitor.key.height));
                this.size
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            }
            HandMeasureEvent::Stopped(loss) => {
                this.error = Some(stopped_advice(*loss).into());
                cx.notify();
            }
        })
        .detach();
        cx.observe(&measure, |_, _, cx| cx.notify()).detach();
        cx.observe_in(&monitors, window, |this, _, window, cx| {
            this.follow_display(window, cx);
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
        let [left, below] = field_text(config::DEFAULT_SIGHT_ORIGIN.xy().into());
        let sight_below = cx.new(|cx| InputState::new(window, cx).placeholder(below));
        let sight_left = cx.new(|cx| InputState::new(window, cx).placeholder(left));
        let edge_margin = cx.new(|cx| InputState::new(window, cx).placeholder("0"));
        let screen_groups = cx.new(|cx| ScreenGroups::new(hub.clone(), workspace.clone(), cx));
        cx.observe(&screen_groups, |_, _, cx| cx.notify()).detach();
        let mut view = Self {
            hub,
            workspace,
            picker,
            size,
            measure,
            size_source: None,
            size_read: None,
            size_exact: None,
            screen_id: 0,
            saved: [false; SCREEN_COUNT],
            high_power: [false; SCREEN_COUNT],
            power_choice: None,
            session: None,
            sight: SightChoice::assumed(),
            sight_below,
            edge_margin,
            sight_left,
            sight_saved: false,
            used_brightness: None,
            screen_groups,
            use_for_group: false,
            sight_tracker: None,
            sight_read: None,
            pattern: PatternSlot::new(|this| &mut this.pattern, Self::on_pattern_event, window, cx),
            saved_layout: None,
            placing: false,
            saving: false,
            error: None,
            marker_light: None,
            capture: None,
            live: None,
        };
        view.follow_display(window, cx);
        Self::read_saved(cx);
        view
    }

    /// Whether leaving would lose something: the aims so far, a result that isn't saved, or the
    /// end of a save.
    pub(crate) fn in_progress(&self) -> bool {
        self.session.is_some() || self.saving
    }

    pub(crate) fn saving(&self) -> bool {
        self.saving
    }

    /// For the tests of the shell, which have the same condition.
    #[cfg(all(test, feature = "ui-automation", not(windows)))]
    pub(crate) fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    fn read_saved(cx: &mut Context<Self>) {
        let read =
            runtime::spawn(async { (read_saved_screens().await, high_power_screens().await) });
        cx.spawn(async move |this, cx| {
            let Ok((saved, high_power)) = read.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.saved = saved;
                this.high_power = high_power;
                cx.notify();
            });
        })
        .detach();
    }

    /// Saved with the screen.
    fn marker_power(&self) -> MarkerPower {
        let was_high = self.high_power[usize::from(self.screen_id)];
        self.power_choice
            .unwrap_or_else(|| default_power(was_high, false))
    }

    /// Fills the Measure it fields from the tracker's saved sight offset, once per tracker.
    fn load_sight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.selected(cx).cloned() else {
            return;
        };
        let Some(client) = self.hub.read(cx).client() else {
            return;
        };
        if self.sight_tracker != Some(device.uuid) {
            if self.sight_tracker.replace(device.uuid).is_some() {
                // What is there belongs to the tracker before.
                self.sight = SightChoice::assumed();
                for field in [&self.sight_below, &self.sight_left] {
                    field.update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
            self.sight_saved = false;
            self.sight_read = None;
        }
        if self.sight_read.is_some() {
            return;
        }
        let tracker = client.device(device);
        let read = runtime::spawn(async move { tracker.sight_offset().await });
        self.sight_read = Some(cx.spawn_in(window, async move |this, cx| {
            let stored = read.await.map_err(|error| error.to_string());
            let _ = this.update_in(cx, |this, window, cx| {
                match stored.and_then(|stored| stored.map_err(|error| error.to_string())) {
                    Ok(Some(origin)) => this.fill_sight(origin, window, cx),
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "Couldn't read the sight offset");
                        this.sight_read = None;
                    }
                }
            });
        }));
    }

    /// Shows the sight offset that the tracker has saved, unless the player has typed one.
    fn fill_sight(&mut self, origin: [f32; 2], window: &mut Window, cx: &mut Context<Self>) {
        let fields = [&self.sight_left, &self.sight_below];
        if fields
            .iter()
            .any(|field| !field.read(cx).value().is_empty())
        {
            return;
        }
        for (field, text) in fields.into_iter().zip(field_text(origin)) {
            field.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        if self.sight == SightChoice::assumed() {
            self.sight = SightChoice::Measured;
        }
        self.sight_saved = true;
        cx.notify();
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

    /// The fixed sight offset in meters, from the chosen preset or the typed millimeters.
    fn chosen_sight(&self, cx: &App) -> Result<[f64; 2], String> {
        match self.sight {
            SightChoice::Preset(origin) => Ok(origin.map(f64::from)),
            SightChoice::Measured => parse_origin(
                self.sight_left.read(cx).value().as_ref(),
                self.sight_below.read(cx).value().as_ref(),
            ),
        }
    }

    /// Follows the display chosen on the page. Another display proposes the screen it was
    /// calibrated as, that screen's marker power, and its own size. A list refresh that leaves the choice alone changes
    /// nothing, and neither does a new choice while a calibration runs.
    fn follow_display(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_some() {
            return;
        }
        let workspace = self.workspace.read(cx);
        let selected = workspace.monitors.read(cx).selected_monitor().cloned();
        let display = selected.as_ref().map(|monitor| monitor.id);
        if display != self.size_source.as_ref().map(|(id, _)| *id) {
            self.screen_id = display
                .and_then(|id| workspace.calibrations.get(&id).copied())
                .unwrap_or(0);
            self.power_choice = None;
        }
        self.read_size(selected, window, cx);
        cx.notify();
    }

    /// Fills the diagonal from the display's saved calibration, else its EDID, unless the player
    /// typed one first.
    fn read_size(
        &mut self,
        selected: Option<MonitorInfo>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = selected
            .as_ref()
            .map(|monitor| (monitor.id, monitor.key.clone()));
        if source == self.size_source {
            return;
        }
        // A size entered for the previous display would be wrong for this one.
        self.size
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.size_source.clone_from(&source);
        self.size_exact = None;
        let Some(monitor) = selected else { return };
        let saved = self
            .workspace
            .read(cx)
            .calibrations
            .get(&monitor.id)
            .copied();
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
            let finding = tokio::task::spawn_blocking(move || Finding::of_display(&monitor))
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
            let text = diagonal_text(size_m);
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
        let monitor = monitors.selected_monitor().cloned();
        let Some((monitor, aspect)) = monitor.and_then(|monitor| {
            let aspect = monitor.aspect()?;
            Some((monitor, aspect))
        }) else {
            self.error = Some("Select a connected display.".into());
            return;
        };
        let typed = self.size.read(cx).value().trim().to_owned();
        let guessed = typed.is_empty();
        let size_m = match &self.size_exact {
            Some((text, exact)) if *text == typed => Some(*exact),
            _ => {
                let inches = if guessed {
                    Some(NOMINAL_DIAGONAL_IN)
                } else {
                    reference::parse_length_mm(&typed, Unit::Inches)
                        .map(|mm| mm / Unit::Inches.mm())
                        .ok()
                        .filter(|inches| MANUAL_DIAGONAL_RANGE_IN.contains(inches))
                };
                inches
                    .and_then(|inches| KnownSize::Diagonal { inches }.size_for_aspect(aspect).ok())
            }
        };
        let Some(size_m) = size_m else {
            self.error = Some(format!(
                "Enter the screen size in inches, from {} to {}.",
                MANUAL_DIAGONAL_RANGE_IN.start(),
                MANUAL_DIAGONAL_RANGE_IN.end()
            ));
            return;
        };
        let sight = match self.chosen_sight(cx) {
            Ok(sight) => sight,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        if guessed
            && (self.sight != SightChoice::Measured
                || sight[0].hypot(sight[1]) < MIN_SCALE_OFFSET_M)
        {
            self.error = Some("Enter the screen size in inches. Leaving it empty requires a measured sight offset of at least 3 cm.".into());
            return;
        }
        if let Err(error) = self.chosen_margin(cx) {
            self.error = Some(error);
            return;
        }
        if !self
            .pattern
            .open(&monitor, PatternMode::ManualPlacement, cx)
        {
            self.error = Some("Could not open the target on the selected display.".into());
            return;
        }
        let id = self.screen_id;
        self.marker_light = Some(AbortOnDropHandle::new(runtime::spawn(async move {
            match client.hold_markers(id).await {
                Ok(_hold) => std::future::pending::<()>().await,
                Err(error) => tracing::warn!(%error, "Could not light the marker board"),
            }
        })));
        let slot = self.screen_id;
        let read = runtime::spawn(async move {
            config::screen_calibrations_async()
                .await
                .calibrations
                .into_iter()
                .find_map(|(id, screen)| (id == slot).then_some(screen))
        });
        self.saved_layout = Some(cx.spawn(async move |this, cx| {
            let Ok(Some(screen)) = read.await else { return };
            let ticks = screen.object_points.map(|p| {
                let uv = screen.homography.transform_point(&Point2::new(p.x, p.y));
                [
                    f64::from(uv.x).clamp(0.0, 1.0),
                    f64::from(uv.y).clamp(0.0, 1.0),
                ]
            });
            let _ = this.update(cx, |this, cx| {
                if let Some(pattern) = this.pattern.window() {
                    pattern.place_markers(
                        ticks,
                        manual::screen_size_m(&screen).unwrap_or(size_m),
                        cx,
                    );
                }
            });
        }));

        self.placing = true;
        self.error = None;
        self.used_brightness = None;
        self.use_for_group = false;
        self.session = Some(Session {
            device,
            sight,
            display: monitor,
            size_m,
            guessed,
            index: 0,
            fit: None,
        });
    }

    fn on_pattern_event(
        &mut self,
        event: PatternEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PatternEvent::Capture => self.start_aiming(window, cx),
            PatternEvent::Lost(loss) => {
                self.reset(window, cx);
                if loss == PatternLoss::WrongMonitor {
                    self.error = Some(WRONG_MONITOR_ADVICE.into());
                }
            }
            PatternEvent::Nudge(_) => {}
            PatternEvent::Brightness(step) => self.change_brightness(step),
        }
    }

    fn open_measure(&mut self, method: Method, cx: &mut Context<Self>) {
        let Some(monitor) = self
            .workspace
            .read(cx)
            .monitors
            .read(cx)
            .selected_monitor()
            .cloned()
        else {
            self.error = Some("Select a connected display.".into());
            cx.notify();
            return;
        };
        self.error = None;
        self.measure.update(cx, |measure, cx| {
            measure.open(method, monitor, Target::default(), cx);
        });
    }

    fn start_aiming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pattern) = self.pattern.window() else {
            return;
        };
        if self.capture.is_some() {
            return;
        }
        let gap_m = match self.chosen_margin(cx) {
            Ok(gap) => gap,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        let Some(placement) = pattern.marker_positions(gap_m, cx) else {
            self.error = Some("Check the marker layout on the selected display.".into());
            cx.notify();
            return;
        };
        cx.notify();
        self.error = None;
        self.placing = false;
        let Some(session) = &self.session else { return };
        let Some(client) = self.hub.read(cx).client() else {
            self.reset(window, cx);
            self.error = Some("Reconnect the tracker and try again.".into());
            return;
        };
        let tracker = client.device(session.device.clone());
        let (size_m, guessed) = (session.size_m, session.guessed);
        let sight = session.sight;
        let live = Arc::new(watch::Sender::new(Live::default()));
        self.live = Some(Arc::clone(&live));
        let (tx, mut rx) = watch::channel(AimState::new(0, "Aim at the dot"));
        let pending = AbortOnDropHandle::new(runtime::spawn(async move {
            // The player may tune brightness during the aims. The tracker gets its own setting
            // back when the hold drops. Firmware without fixed exposure just has no control.
            let exposure = match tracker.hold_calibration_exposure().await {
                Ok((hold, exposure_us, gain)) => {
                    let start = Brightness::start(brightness::nearest(exposure_us, gain));
                    live.send_modify(|live| live.brightness = Some(start));
                    let (tracker, live) = (tracker.clone(), Arc::clone(&live));
                    let changes = AbortOnDropHandle::new(runtime::spawn(async move {
                        brightness::follow(&live, |exposure_us, gain| {
                            let tracker = tracker.clone();
                            async move { tracker.set_calibration_exposure(exposure_us, gain).await }
                        })
                        .await;
                    }));
                    Some((changes, hold))
                }
                Err(error) => {
                    tracing::info!(%error, "Brightness control is unavailable for this tracker");
                    None
                }
            };
            // Ends with the aims, or the hub would keep working out the view for nobody.
            let _view = tracker.subscribe_marker_view().await.ok().map(|mut view| {
                let live = Arc::clone(&live);
                AbortOnDropHandle::new(runtime::spawn(async move {
                    while let Some(Ok(spots)) = view.next().await {
                        live.send_modify(|live| live.spots = spots);
                    }
                }))
            });
            let layout = placement.anchors(size_m);
            let mut frames = tracker.subscribe_aims().await.map_err(|e| e.to_string())?;
            let total = aim(0).total;
            let mut samples = Vec::with_capacity(total);
            let mut hold = Hold::default();
            for index in 0..total {
                let step = aim(index);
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
                    let Live { spots, brightness } = live.borrow().clone();
                    let state = AimState {
                        index,
                        status: update.status,
                        progress: update.progress,
                        guide: guidance(&spots),
                        spots,
                        brightness: brightness.map(|brightness| brightness.wanted),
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
            let size_m = if guessed {
                let ticks = placement
                    .ticks
                    .map(|[u, v]| Point2::new(u * size_m[0], v * size_m[1]));
                let estimate =
                    manual::solve(size_m, ticks, None, &samples).map_err(|e| e.to_string())?;
                let fitted = f64::from(estimate.zero.translation.vector.xy().norm());
                if fitted < 1e-3 {
                    return Err("Could not tell the screen size. Enter it in inches.".to_owned());
                }
                let scale = sight[0].hypot(sight[1]) / fitted;
                size_m.map(|d| d * scale)
            } else {
                size_m
            };
            manual::solve(size_m, placement.anchors(size_m), Some(sight), &samples)
                .map_err(|e| e.to_string())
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
                        if let Some(pattern) = this.pattern.window() {
                            pattern.show(
                                PatternMode::ManualAim {
                                    index,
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
                        this.note_brightness();
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    /// Remembers a changed brightness, so that the other trackers on the screen can get it too.
    fn note_brightness(&mut self) {
        let brightness = self.live.as_ref().and_then(|live| live.borrow().brightness);
        self.used_brightness = brightness.and_then(Brightness::changed_to);
    }

    /// The brightness that this calibration needed, when trackers on the screen don't share it yet.
    /// `None` as well while the hub's screens aren't known.
    fn new_shared_exposure(&self, cx: &App) -> Option<SharedExposure> {
        let (exposure_us, gain) = brightness::LADDER[self.used_brightness?];
        let groups = self.screen_groups.read(cx);
        groups.screens()?;
        // With other markers, the screen starts over like a new one. A new one shares its exposure
        // with the screens that have the same markers.
        let same_markers = |group: &&ScreenGroup| {
            power_of(group) == self.marker_power() && !group.screen_ids.is_empty()
        };
        let place = groups
            .group_with(self.screen_id)
            .filter(same_markers)
            .or_else(|| groups.groups().iter().find(same_markers));
        let now = place
            .and_then(|group| group.preset.as_ref())
            .map(|preset| (preset.exposure_us, preset.gain));
        (now != Some((exposure_us.into(), gain.into()))).then(|| SharedExposure {
            exposure_us,
            gain,
            place: place.map(|group| (group.id, group.name.clone())),
            now,
        })
    }

    /// Moves the tracker `step` rungs along the brightness scale.
    fn change_brightness(&self, step: i32) {
        let Some(live) = &self.live else { return };
        live.send_if_modified(|live| {
            live.brightness
                .as_mut()
                .is_some_and(|brightness| brightness.step(step as isize))
        });
    }

    /// What saving does with the changed brightness. The first screen with its markers gets it. Later
    /// it would change every tracker on the screens that share it, so that is up to the person.
    fn shared_exposure_choice(&self, shared: &SharedExposure, cx: &Context<Self>) -> Div {
        let used = format!("You used {} µs, gain {}.", shared.exposure_us, shared.gain);
        let block = div().flex().flex_col().gap_2();
        let Some((_, place)) = &shared.place else {
            return block.child(format!(
                "{used} Saving sets this for every tracker on {}.",
                screen_label(self.screen_id)
            ));
        };
        let now = match shared.now {
            Some((exposure_us, gain)) => {
                format!("Trackers on {place} share {exposure_us} µs, gain {gain}.")
            }
            None => format!("Trackers on {place} have no shared exposure yet."),
        };
        block.child(format!("{used} {now}")).child(
            Checkbox::new("manual-use-for-group")
                .label("Also use this for every tracker there")
                .checked(self.use_for_group)
                .on_click(cx.listener(|this, checked, _, cx| {
                    this.use_for_group = *checked;
                    cx.notify();
                })),
        )
    }

    fn close_pattern(&mut self, cx: &mut App) {
        self.saved_layout = None;
        self.marker_light = None;
        self.pattern.close(cx);
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_pattern(cx);
        self.capture = None;
        self.session = None;
        self.error = None;
        // The choice may have moved to another display meanwhile.
        self.follow_display(window, cx);
    }

    /// Saves the screen, and this tracker's zero too when `with_zero`.
    fn save(&mut self, with_zero: bool, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let Some(fit) = &session.fit else { return };
        if self.saving || fit.quality < Quality::Poor {
            return;
        }
        cx.notify();
        let Some(client) = self.hub.read(cx).client() else {
            self.error = Some("Reconnect the tracker before saving.".into());
            return;
        };
        let uuid = session.device.uuid;
        let tracker = client.device(session.device.clone());
        let display = session.display.clone();
        let screen_id = self.screen_id;
        let writer = cx.global::<UiStateWriter>().clone();
        let mut fit = fit.clone();
        fit.screen.marker_power = self.marker_power();
        let shared = self.new_shared_exposure(cx).and_then(|shared| {
            (shared.place.is_none() || self.use_for_group).then_some((
                shared.place.map(|(id, _)| id),
                TrackingExposurePreset {
                    exposure_us: u32::from(shared.exposure_us),
                    gain: u32::from(shared.gain),
                },
            ))
        });
        self.saving = true;
        self.error = None;
        let pending = runtime::spawn(async move {
            tracker
                .save_aim_calibration(screen_id, &fit.screen, with_zero.then_some(&fit.zero))
                .await
                .map_err(|error| error.to_string())?;
            if let Err(error) = writer
                .update(move |state| state.remember_calibration_screen(display.link(screen_id)))
                .await
            {
                tracing::warn!("Could not remember the calibrated display: {error:?}");
            }
            if let Some((place, preset)) = shared {
                let place = match place {
                    Some(place) => Some(place),
                    None => new_place(&client, screen_id).await,
                };
                if let Some(place) = place {
                    if let Err(error) = client.set_group_exposure(place, preset).await {
                        tracing::warn!(%error, "Could not save the brightness for the screen");
                    }
                } else {
                    tracing::warn!("The hub did not take in the new screen in time");
                }
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = pending
                .await
                .map_err(|e| e.to_string())
                .and_then(|result: Result<(), String>| result);
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        if with_zero {
                            this.workspace
                                .update(cx, |w, cx| w.set_alignment(uuid, Alignment::Saved, cx));
                            crate::views::zero::saved_elsewhere(uuid, cx);
                        }
                        this.session = None;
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

/// A brightness to share with every tracker on the screen.
struct SharedExposure {
    exposure_us: u16,
    gain: u8,
    /// The group that has the screen already, and its name.
    place: Option<(u32, String)>,
    /// What trackers there share now.
    now: Option<(u32, u32)>,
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
            if self.pattern.window().is_some() {
                let index = session.index;
                let step = aim(index);
                panel = panel.child(if self.placing {
                    "Match the six guides on the display. Turn off other markers.".to_owned()
                } else {
                    format!(
                        "Aim {} of {} · {} · {}",
                        index + 1,
                        step.total,
                        step.distance.label(),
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
                        .on_click(cx.listener(|this, _, window, cx| this.start_aiming(window, cx))),
                    );
                }
            } else if let Some(fit) = &session.fit {
                let quality = match fit.quality {
                    Quality::Good => "Quality: Good.",
                    Quality::Acceptable => "Quality: Acceptable.",
                    Quality::Unusable => {
                        "Quality: Unusable. The aim check missed by too much to save this calibration. Check the marker positions and sight offset before starting over."
                    }
                    Quality::VeryPoor => {
                        "Quality: Very poor. This calibration cannot be saved. Check the marker positions and rotations, then start over with steady holds and all six markers in view."
                    }
                    Quality::Poor => {
                        "Quality: Poor. You can save it, but it may aim off. Repeat it with steadier holds, different distances, and all six markers in view."
                    }
                };
                let brightness = self
                    .new_shared_exposure(cx)
                    .map(|shared| self.shared_exposure_choice(&shared, cx));
                panel = panel
                    .child(format!(
                        "Screen fit: {:.1} mm RMS across six markers and {FITTED_AIMS} aims.",
                        fit.screen_mm
                    ))
                    .child(format!(
                        "Aim check: {:.1} mm RMS from the {} dots left out of the fit.",
                        fit.validation_mm,
                        manual::CHECKS
                    ))
                    .child(quality);
                if fit.quality >= Quality::Poor {
                    panel = panel
                    .children(brightness)
                    .child(
                        button(
                            "manual-accept-zero",
                            if self.saving {
                                "Saving…"
                            } else {
                                "Save screen and zero (Recommended)"
                            },
                            ButtonKind::Primary,
                            p,
                        )
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(true, cx))),
                    )
                    .child(
                        button(
                            "manual-accept-screen",
                            "Save screen only",
                            ButtonKind::Secondary,
                            p,
                        )
                        .disabled(self.saving)
                        .on_click(cx.listener(|this, _, _, cx| this.save(false, cx))),
                    )
                    .child(div().text_sm().text_color(p.fg_muted).child(
                        "Saving the zero also replaces this tracker's saved sight offset with the one you chose. Saving only the screen keeps the tracker's saved sight offset and zero.",
                    ));
                }
            } else if self.capture.is_some() {
                panel = panel.child("Checking your aims…");
            }
            body = body.child(panel).child(
                button("manual-retry", "Start over", ButtonKind::Secondary, p)
                    .disabled(self.saving)
                    .on_click(cx.listener(|this, _, window, cx| this.reset(window, cx))),
            );
        } else {
            body = body.children(self.setup(p, cx));
        }
        if let Some(error) = &self.error {
            body = body.child(alert(AlertKind::Danger, p, error.clone()));
        }
        let mut footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                button("manual-cancel", "Cancel", ButtonKind::Ghost, p)
                    .disabled(self.saving)
                    .on_click(|_, _, cx| cx.defer(crate::shell::finish_calibration)),
            );
        if self.session.is_none() {
            footer = footer.child(
                button(
                    "manual-start",
                    "Show marker positions",
                    ButtonKind::Primary,
                    p,
                )
                .disabled(self.selected(cx).is_none())
                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
            );
        }
        body = body.child(footer);
        scroll_area(
            "calibrate-manual-scroll",
            div().size_full(),
            div()
                .id("calibrate-manual")
                .size_full()
                .text_color(p.fg)
                .child(page(
                    p,
                    "Manual screen calibration",
                    Some("Calibrate the display without a depth camera.".into()),
                    [body.into_any_element()],
                )),
        )
    }
}

/// The questions before the first aim, in the order automatic calibration asks them.
impl ManualView {
    fn setup(&self, p: &Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            experimental(
                p,
                "Manual calibration has low accuracy and is still being tested. You cannot save a Very poor or Unusable result. Check your aim against a target before you rely on it.",
            )
            .into_any_element(),
            self.display_card(p, cx).into_any_element(),
            self.markers_card(p, cx).into_any_element(),
            self.size_card(p, cx).into_any_element(),
            self.tracker_card(p, cx).into_any_element(),
            div()
                .child(format!("Next, place six markers, then follow {} targets. Hold steady until each ring fills. No shots needed. The result is better if you stand at a different distance for each target.", manual::TARGETS.len()))
                .into_any_element(),
        ]
    }

    fn display_card(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let note =
            self.saved[usize::from(self.screen_id)].then(|| replaces_note(self.screen_id).into());
        let view = cx.entity();
        card(p)
            .gap_4()
            .child(self.picker.clone())
            .child(screen_number_picker(
                p,
                self.screen_id,
                self.saved,
                note,
                move |id, cx| {
                    view.update(cx, |this, cx| {
                        this.screen_id = id;
                        cx.notify();
                    });
                },
            ))
    }

    /// How the markers are wired and where they sit.
    fn markers_card(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let view = cx.entity();
        card(p)
            .gap_4()
            .child(card_title(p, "2. Markers"))
            .child(marker_power_choice(p, self.marker_power(), move |power, cx| {
                view.update(cx, |this, cx| {
                    this.power_choice = Some(power);
                    cx.notify();
                });
            }))
            .child(
                field("Gap from the picture to the marker case (mm)", &self.edge_margin).child(
                    div().text_sm().text_color(p.fg_muted).child(
                        "Measure from the lit picture to the nearest edge of the marker case. Leave it empty if they touch. Odyssey adds the LED offset for each marker’s rotation.",
                    ),
                ),
            )
    }

    fn size_card(&self, p: &Palette, cx: &Context<Self>) -> Div {
        let measure = self.measure.read(cx);
        let view = cx.entity();
        card(p)
            .gap_3()
            .child(card_title(p, "3. How big is the screen?"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(icon(Icon::ScreenSize, 64.0, p.fg_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child("Inches, corner to corner, as listed on the box. If the display reports its size, Desktop fills it in. You can leave it empty with a measured sight offset of at least 3 cm. Use a flat, upright display.")
                            .child(div().w(px(200.)).child(Input::new(&self.size))),
                    ),
            )
            .children((!measure.is_open()).then(|| {
                prompt(
                    p,
                    "Measure the size by hand",
                    "Use this when the display reports no size or the number looks wrong. Measure the screen with a tape measure or a credit card. It takes about a minute.",
                    false,
                    move |method, cx| {
                        view.update(cx, |this, cx| this.open_measure(method, cx));
                    },
                )
            }))
            .children(measure.is_shown().then(|| self.measure.clone()))
    }

    /// The tracker chosen in Setup, with the others to switch to, and where its sight is.
    fn tracker_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let selected = self.workspace.read(cx).selected_device;
        let hub = self.hub.read(cx);
        let trackers: Vec<(usize, [u8; 6], String)> = hub
            .devices
            .iter()
            .filter(|device| device.events_connected)
            .enumerate()
            .map(|(i, device)| (i, device.uuid, device_label_in(device, &hub.devices)))
            .collect();
        let mut stage = card(p)
            .gap_3()
            .child(card_title(p, "4. Where is the tracker?"));
        stage =
            match trackers.as_slice() {
                [] => stage.child("Connect an ATS tracker to start."),
                [(_, uuid, label)] if selected == Some(*uuid) => {
                    stage.child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()))
                }
                _ => stage.child(div().flex().flex_wrap().gap_2().children(
                    trackers.into_iter().map(|(i, uuid, label)| {
                        button(
                            ("manual-device", i),
                            label,
                            selected_kind(selected == Some(uuid)),
                            p,
                        )
                        .small()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace.update(cx, |w, cx| w.select_device(uuid, cx));
                        }))
                    }),
                )),
            };
        let choice = |label: &'static str, which: SightChoice| {
            button(label, label, selected_kind(self.sight == which), p)
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sight = which;
                    cx.notify();
                }))
        };
        stage = stage
            .child("Tell Odyssey where the tracker sits relative to your sight. The screen fit holds this offset fixed, and saving the zero afterward updates the tracker's saved sight offset.")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(
                        presets().map(|(name, origin)| choice(name, SightChoice::Preset(origin))),
                    )
                    .child(choice("Measure it", SightChoice::Measured)),
            );
        if let SightChoice::Preset(origin) = self.sight {
            let (across, height) = sight_position(origin);
            return stage.child(format!("{height}. {across}."));
        }
        stage
            .children(
                self.sight_saved
                    .then_some("Filled in from the sight offset saved on this tracker."),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .child(field("Below the sight (mm)", &self.sight_below))
                    .child(field("Left of the sight (mm)", &self.sight_left)),
            )
            .child("Measure from the middle of the tracker to the sight line. Use a negative number for above or right.")
    }
}

fn selected_kind(selected: bool) -> ButtonKind {
    if selected {
        ButtonKind::Selected
    } else {
        ButtonKind::Secondary
    }
}

/// A screen's diagonal in inches, as the size field takes it.
fn diagonal_text([width_m, height_m]: [f64; 2]) -> String {
    format!("{:.1}", width_m.hypot(height_m) / METERS_PER_INCH)
}

/// A short number field under its label.
fn field(label: &'static str, input: &Entity<InputState>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(label)
        .child(div().w(px(140.)).child(Input::new(input)))
}

/// How far from the display to stand for an aim, compared with the other aims.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Distance {
    Near,
    Midway,
    Far,
}

impl Distance {
    pub(crate) const ALL: [Self; 3] = [Self::Near, Self::Midway, Self::Far];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Near => "Near",
            Self::Midway => "Midway",
            Self::Far => "Far",
        }
    }
}

/// How to roll the tracker for an aim.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tilt {
    Left,
    Level,
    Right,
}

impl Tilt {
    /// Right is positive.
    pub(crate) fn degrees(self) -> i8 {
        match self {
            Self::Left => -25,
            Self::Level => 0,
            Self::Right => 25,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Left => "Tilt about 25° left",
            Self::Level => "No tilt",
            Self::Right => "Tilt about 25° right",
        }
    }
}

pub(crate) struct Aim {
    pub(crate) target: [f64; 2],
    pub(crate) distance: Distance,
    pub(crate) tilt: Tilt,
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

pub(crate) fn aim(index: usize) -> Aim {
    use Distance::{Far, Midway, Near};
    use Tilt::{Left, Level, Right};
    const POSES: [(Distance, Tilt); manual::TARGETS.len()] = [
        (Near, Left),
        (Midway, Right),
        (Far, Level),
        (Far, Right),
        (Near, Left),
        (Midway, Right),
        (Near, Level),
        (Far, Left),
        (Midway, Level),
        (Far, Left),
        (Near, Right),
        (Midway, Left),
        (Far, Right),
        (Near, Left),
        (Midway, Level),
    ];
    let (distance, tilt) = POSES[index];
    Aim {
        target: manual::TARGETS[index],
        distance,
        tilt,
        total: POSES.len(),
        check: index >= FITTED_AIMS,
    }
}

#[cfg(all(test, feature = "ui-automation"))]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn a_saved_sight_offset_leaves_a_typed_one_alone(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(ManualView::new);
        window
            .update(cx, |view, window, cx| {
                let shown = |view: &ManualView, cx: &App| {
                    [&view.sight_left, &view.sight_below]
                        .map(|field| field.read(cx).value().to_string())
                };
                view.fill_sight([0.0, -0.04], window, cx);
                assert!(view.sight == SightChoice::Measured);
                assert_eq!(shown(view, cx), ["0", "40"]);

                // The read of another tracker's offset takes longer than typing.
                view.sight_below
                    .update(cx, |input, cx| input.set_value("52", window, cx));
                view.fill_sight([0.0, -0.06], window, cx);
                assert_eq!(shown(view, cx), ["0", "52"]);
            })
            .expect("test window open");
    }

    #[gpui::test]
    fn a_change_of_the_display_list_keeps_the_chosen_screen(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(ManualView::new);
        window
            .update(cx, |view, _, cx| {
                view.screen_id = 1;
                let monitors = view.workspace.read(cx).monitors.clone();
                // Another display was plugged in.
                monitors.update(cx, |_, cx| cx.notify());
            })
            .expect("test window open");
        cx.run_until_parked();
        let chosen = window.update(cx, |view, _, _| view.screen_id);
        assert_eq!(chosen.expect("test window open"), 1);
    }
}
