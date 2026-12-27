//! Creating the wizard, its camera thread and its event pumps.

use std::rc::Rc;

use gpui::{App, AppContext as _, Context, Task, Window};
use odyssey_autocalib::camera::CaptureSettings;
use odyssey_autocalib::display::{DisplayLookup, LookupNote, LookupSource};
use odyssey_autocalib::session::{Correction, SessionOptions, corrections};
use odyssey_hub_common::config::{self, UiState};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::{CameraList, Stage, Wizard};
use crate::cli::CalibrateArgs;
use crate::components::screen_picker::MonitorInfo;
use crate::hub::HubHandle;
use crate::runtime;
use crate::screen_groups::ScreenGroups;
use crate::ui_state::UiStateWriter;
use crate::views::calibrate::automatic::hand_measure::{HandMeasure, HandMeasureEvent};
use crate::views::calibrate::automatic::kind::Finding;
use crate::views::calibrate::automatic::pattern_window::{HostWindow, PatternEvent};
use crate::views::calibrate::automatic::screens::{
    SCREEN_COUNT, high_power_screens, read_saved_screens,
};
use crate::views::calibrate::automatic::settings::SizeField;
use crate::views::calibrate::automatic::worker::{
    Backend, DEMO_DIAGONAL_IN, Event, Worker, demo_scene,
};
use crate::workspace::WorkspaceHandle;

impl Wizard {
    /// Creates the wizard's state, camera thread and event pumps. The
    /// command-line answers, if any, are consumed by this wizard.
    pub(crate) fn new(
        args: Option<CalibrateArgs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let had_args = args
            .as_ref()
            .is_some_and(|args| *args != CalibrateArgs::default());
        let args = args.unwrap_or_default();
        let demo = args.demo;

        let monitors = cx.global::<WorkspaceHandle>().0.read(cx).monitors.clone();
        let (camera_events, camera_receiver) = unbounded_channel::<Event>();
        let (pattern_loss, pattern_receiver) = unbounded_channel::<PatternEvent>();
        let backend = if demo {
            Backend::Demo {
                overscan_fraction: args.demo_overscan_percent.unwrap_or(0.0) / 100.0,
            }
        } else {
            Backend::Hardware
        };
        let worker = Rc::new(Worker::spawn(backend, camera_events));

        let selected = monitors.read(cx).selected_monitor().cloned();
        let remembered_screen = selected
            .as_ref()
            .and_then(|monitor| linked_screen(monitor, cx));
        let finding_task = selected
            .clone()
            .map(|monitor| Self::finding_task(monitor, demo, cx));

        let measure = cx.new(|cx| HandMeasure::new(monitors.clone(), window, cx));
        cx.subscribe(&measure, |this, _, event: &HandMeasureEvent, cx| {
            this.on_measure_event(event, cx);
        })
        .detach();
        cx.observe(&monitors, |this, _, cx| this.sync_selection(cx))
            .detach();
        // Auto-start waits for the hub to connect, which follows server start.
        let hub = cx.global::<HubHandle>().0.clone();
        let workspace = cx.global::<WorkspaceHandle>().0.clone();
        cx.observe(&workspace, |this, _, cx| this.sync_links(cx))
            .detach();
        let screen_groups = cx.new(|cx| ScreenGroups::new(hub.clone(), workspace, cx));
        cx.observe(&screen_groups, |_, _, cx| cx.notify()).detach();
        cx.observe(&hub, |this, _, cx| {
            this.maybe_auto_start(cx);
            this.sync_marker_light(cx);
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            this.host_window = HostWindow::of(window, cx);
        })
        .detach();
        // Closing the window drops the wizard, and with it the camera thread.
        // The pattern window is a separate window that has to be closed too.
        cx.on_release(|this, cx| {
            if let Some(pattern) = this.pattern.take() {
                pattern.close(cx);
            }
        })
        .detach();

        let tasks = vec![
            Self::pump_camera(camera_receiver, cx),
            Self::pump_pattern(pattern_receiver, cx),
            Self::load_startup(args.monitor, cx),
        ];

        Self {
            demo,
            monitors,
            stage: Stage::Setup,
            step: 0,
            worker,
            host: window.window_handle(),
            host_window: HostWindow::of(window, cx),
            selected,
            remembered_screen,
            screen_choice: args.screen_id,
            saved: [false; SCREEN_COUNT],
            high_power: [false; SCREEN_COUNT],
            corrections: vec![Vec::new(); SCREEN_COUNT],
            ui_state: UiState::default(),
            ui_state_writer: cx.global::<UiStateWriter>().clone(),
            cameras: CameraList::Searching,
            camera_choice: args.camera.clone(),
            size_text: args.diagonal_in.map_or_default(|d| d.to_string()),
            size_field: SizeField::Diagonal,
            kind_choice: args.kind,
            power_choice: None,
            screen_groups,
            finding: None,
            manual_size: args.diagonal_in.is_some(),
            reference: None,
            measure,
            use_measured: false,
            notes: Vec::new(),
            list_pending: false,
            setup_ready: false,
            auto_start: had_args && args.monitor.is_some(),
            color_exposure: args
                .rgb_exposure_us
                .unwrap_or(CaptureSettings::default().color_exposure_us),
            ir_exposure: SessionOptions::default().ir_exposure_us,
            session: 0,
            restarting: false,
            exposure_restart: None,
            preview: None,
            markers: None,
            progress: None,
            finished: None,
            failure: None,
            saved_to: None,
            undone: None,
            saving: false,
            save_error: None,
            attempt_status: None,
            attempt_saving: false,
            pattern: None,
            pattern_loss,
            same_monitor: false,
            hidden: false,
            flow: None,
            camera_poll: Some(Self::poll_cameras(cx)),
            marker_light: None,
            finding_task,
            save_task: None,
            _tasks: tasks,
        }
    }

    fn pump_camera(mut receiver: UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    fn pump_pattern(
        mut receiver: UnboundedReceiver<PatternEvent>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                if this
                    .update(cx, |this, cx| this.on_pattern_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    /// Applies the monitor from the command line, then loads what Setup needs to
    /// default its choices.
    fn load_startup(monitor_arg: Option<usize>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            if let Some(number) = monitor_arg {
                let applied = this.update(cx, |this, cx| {
                    let count = this.monitors.read(cx).monitors().len();
                    if number == 0 || number > count {
                        this.note(
                            format!("Couldn't find Display {number}. Choose a display below."),
                            cx,
                        );
                        this.auto_start = false;
                    } else {
                        this.monitors
                            .update(cx, |monitors, cx| monitors.select(number - 1, cx));
                    }
                });
                if applied.is_err() {
                    return;
                }
            }
            let state = runtime::spawn(async { config::ui_state_async().await.into_value() });
            let saved = runtime::spawn(read_saved_screens());
            let high_power = runtime::spawn(high_power_screens());
            let (Ok(state), Ok(saved)) = (state.await, saved.await) else {
                return;
            };
            let high_power = high_power.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.ui_state = state;
                this.high_power = high_power;
                this.saved = saved;
                this.setup_ready = true;
                Self::refresh_corrections(cx);
                cx.notify();
                this.maybe_auto_start(cx);
            });
        })
    }

    /// Reads the selected display's own size. The lookup reads files, so it
    /// stays off the UI thread.
    fn finding_task(monitor: MonitorInfo, demo: bool, cx: &mut Context<Self>) -> Task<()> {
        let read = runtime::spawn(read_finding(monitor.clone(), demo));
        cx.spawn(async move |this, cx| {
            let Ok(finding) = read.await else { return };
            let _ = this.update(cx, |this, cx| {
                // The selection may have moved on while the files were read.
                if this.selected.as_ref() == Some(&monitor) {
                    this.finding = Some(finding);
                    cx.notify();
                    this.maybe_auto_start(cx);
                }
            });
        })
    }

    /// Follows the monitor choice in Setup: a new monitor needs its own size read and its own
    /// answers. A list refresh that leaves the choice alone changes nothing. After Setup the calibration belongs to the
    /// display it was started on, even when that one turns off and another becomes the choice.
    pub(super) fn sync_selection(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Setup {
            return;
        }
        let monitor = self.monitors.read(cx).selected_monitor().cloned();
        cx.notify();
        if monitor == self.selected {
            return;
        }
        // Until Setup is ready, the answers are the command line's, which also chose the display.
        if self.setup_ready
            && monitor.as_ref().map(|monitor| monitor.id)
                != self.selected.as_ref().map(|monitor| monitor.id)
        {
            self.forget_answers();
        }
        self.selected.clone_from(&monitor);
        self.remembered_screen = monitor
            .as_ref()
            .and_then(|monitor| linked_screen(monitor, cx));
        self.finding = None;
        self.finding_task = monitor.map(|monitor| Self::finding_task(monitor, self.demo, cx));
    }

    /// Takes over the links the workspace has read again, which a save changes for every display.
    fn sync_links(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Setup {
            return;
        }
        let linked = self
            .selected
            .as_ref()
            .and_then(|monitor| linked_screen(monitor, cx));
        if linked != self.remembered_screen {
            self.remembered_screen = linked;
            cx.notify();
        }
    }
}

fn linked_screen(monitor: &MonitorInfo, cx: &App) -> Option<u8> {
    let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
    workspace.calibrations.get(&monitor.id).copied()
}

/// The hub's automatic corrections for every screen that has a calibration file.
pub(super) async fn read_corrections() -> Vec<Vec<Correction>> {
    tokio::task::spawn_blocking(|| {
        let dir = config::screens_dir().ok();
        (0..SCREEN_COUNT)
            .map(|id| {
                dir.as_deref()
                    .and_then(|dir| corrections(dir, id as u8).ok())
                    .unwrap_or_default()
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

async fn read_finding(monitor: MonitorInfo, demo: bool) -> Finding {
    if demo {
        let key = &monitor.key;
        let [width_m, height_m] = demo_scene(
            f64::from(key.width) / f64::from(key.height.max(1)),
            DEMO_DIAGONAL_IN,
            true,
            0.0,
        )
        .screen_size_m;
        return Finding::demo(width_m, height_m);
    }
    tokio::task::spawn_blocking(move || Finding::of_display(&monitor))
        .await
        // A panicked lookup is no reason to block calibration.
        .unwrap_or_else(|_| {
            Finding::from_lookup(&DisplayLookup {
                edid: None,
                source: LookupSource::Unavailable,
                note: Some(LookupNote::NotFound),
            })
        })
}
