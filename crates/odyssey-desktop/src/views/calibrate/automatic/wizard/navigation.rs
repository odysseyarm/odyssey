//! Moving between stages: back, retry, failure, exit.

use gpui::Context;
use odyssey_autocalib::session::Step;

use super::{AttemptFile, Stage, Wizard};
use crate::hub::HubHandle;
use crate::views::calibrate::automatic::hand_measure::HandMeasure;
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::pattern_window::PatternMode;
use crate::views::calibrate::automatic::quality::Verdict;
use crate::views::calibrate::automatic::worker::{Command, Failure, NextStep};
use crate::views::calibrate::marker_light::hold_markers_lit;

/// What the recommended button of a step does. Enter does the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MainAction {
    StartCountdown,
    MeasureScreen,
    Save,
    Recalibrate,
}

impl Wizard {
    /// The action that the step recommends, while it is possible. A calibration that is only fair
    /// has none, so that Enter doesn't choose between saving it and trying again.
    pub(crate) fn main_action(&self) -> Option<MainAction> {
        match self.stage {
            Stage::Position if self.same_monitor => {
                self.preview.is_some().then_some(MainAction::StartCountdown)
            }
            Stage::Position => self.position_ready().then_some(MainAction::MeasureScreen),
            Stage::Review if !self.saving => match self.review.as_ref()?.verdict() {
                Verdict::Good => self.can_save().then_some(MainAction::Save),
                Verdict::Fair => None,
                Verdict::Poor => Some(MainAction::Recalibrate),
            },
            _ => None,
        }
    }

    pub(crate) fn run(&mut self, action: MainAction, cx: &mut Context<Self>) {
        match action {
            MainAction::StartCountdown => self.start_countdown(cx),
            MainAction::MeasureScreen => self.measure_screen(cx),
            MainAction::Save => self.save(cx),
            MainAction::Recalibrate => self.begin_position(cx),
        }
    }

    pub(crate) fn set_stage(&mut self, stage: Stage, cx: &mut Context<Self>) {
        self.stage = stage;
        self.exposure_restart = None;
        // Measuring right after moving the slider uses the brightness that the page shows.
        self.finish_ir_exposure_change(cx);
        if stage != Stage::Setup {
            self.measure.update(cx, HandMeasure::cancel);
            self.camera_poll = None;
        } else if self.camera_poll.is_none() {
            self.camera_poll = Some(Self::poll_cameras(cx));
        }
        if stage != Stage::Problem {
            self.step = match self.method() {
                Method::Phone => stage.phone_step(),
                Method::DepthCamera if self.one_spot() => stage.step(),
                Method::DepthCamera => stage.spot_step(self.spots),
            };
        }
        self.sync_marker_light(cx);
        cx.notify();
    }

    /// The hub lights a screen's markers only on request, so the wizard holds one for the screen
    /// chosen in Setup. It starts once the color frames are captured and the screen is being
    /// solved, so the markers have that time to connect and their light never lands in the
    /// capture. Runs again when the hub changes, in case a stage began before it connected or it
    /// stopped lighting the markers.
    pub(super) fn sync_marker_light(&mut self, cx: &mut Context<Self>) {
        let wanted = !self.demo
            && match self.stage {
                Stage::Measuring => self.spots > 0 || self.progress == Some(Step::Solving),
                Stage::Phone | Stage::Markers | Stage::MeasuringMarkers => true,
                // They stay on from the first spot to the last.
                Stage::Position if self.spots > 0 => true,
                // A photo can be taken again while the result is reviewed.
                Stage::Review => self.phone.is_some(),
                _ => false,
            };
        if !wanted {
            self.marker_light = None;
            return;
        }
        if self
            .marker_light
            .as_ref()
            .is_some_and(|hold| !hold.is_finished())
        {
            return;
        }
        let Some(client) = cx.global::<HubHandle>().0.read(cx).client() else {
            tracing::warn!("Markers not requested yet: the hub client is not connected");
            return;
        };
        self.marker_light = Some(hold_markers_lit(client, self.screen_id()));
    }

    /// Stops the camera and takes the pattern down.
    fn release_hardware(&mut self, cx: &mut Context<Self>) {
        self.cancel_flow();
        self.send(Command::Close, cx);
        self.close_pattern(cx);
        self.restarting = false;
    }

    pub(crate) fn back_to_setup(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.release_hardware(cx);
        // Ignore anything the stopped session still reports.
        self.session += 1;
        self.phone = None;
        self.preview = None;
        self.markers = None;
        self.review = None;
        self.save_task = None;
        self.set_stage(Stage::Setup, cx);
        self.sync_selection(cx);
    }

    /// Goes back to Setup to calibrate another screen.
    pub(crate) fn calibrate_another(&mut self, cx: &mut Context<Self>) {
        self.forget_answers();
        self.back_to_setup(cx);
    }

    /// Returns to the workspace after any unfinished measurement is confirmed.
    pub(crate) fn exit(cx: &mut Context<Self>) {
        cx.defer(crate::shell::finish_calibration);
    }

    pub(crate) fn go_home(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Saved || self.saving {
            return;
        }
        let monitor = self.selected.as_ref().map(|monitor| monitor.id);
        cx.defer(move |cx| {
            crate::shell::show_home(cx);
            if let Some(monitor) = monitor {
                crate::views::zero::open(monitor, cx);
            }
        });
    }

    pub(super) fn problem(&mut self, failure: Failure, cx: &mut Context<Self>) {
        // A failed preview can arrive during the same-monitor countdown.
        // Stop it before it can move the problem screen back into Measuring.
        self.cancel_flow();
        self.close_pattern(cx);
        self.failure = Some(failure);
        self.attempt_file = AttemptFile::NotSaved;
        self.set_stage(Stage::Problem, cx);
    }

    /// The button on the problem screen: back to the step that can try again.
    pub(crate) fn retry(&mut self, cx: &mut Context<Self>) {
        let next = self
            .failure
            .as_ref()
            .map_or(NextStep::Setup, Failure::next_step);
        match next {
            NextStep::Markers => {
                if !self.same_monitor {
                    self.open_pattern(PatternMode::Black, cx);
                }
                self.enter_markers(cx);
            }
            NextStep::Setup => self.back_to_setup(cx),
            NextStep::Position => self.position(cx),
            NextStep::FirstSpot => self.begin_position(cx),
        }
    }
}
#[cfg(test)]
impl Wizard {
    /// Navigation tests need no startup I/O that could wake GPUI from Tokio.
    pub(crate) fn stop_startup_io(&mut self) {
        #[expect(
            clippy::used_underscore_binding,
            reason = "the field only holds startup tasks; tests cancel them"
        )]
        self._tasks.clear();
        self.camera_poll = None;
        self.finding_task = None;
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use gpui::{App, AppContext as _, Context, Entity, TestAppContext, WindowHandle, point, px};
    use odyssey_common::{MarkerPower, ScreenId};
    use odyssey_hub_common::config::UiState;
    use odyssey_phone_capture::{Accuracy, Place, Solved};

    use super::{MainAction, Stage, Wizard};
    use crate::cli::CalibrateArgs;
    use crate::views::calibrate::automatic::calibrate_automatic::CalibrateAutomaticView;
    use crate::views::calibrate::automatic::hand_measure::HandMeasureEvent;
    use crate::views::calibrate::automatic::kind::{DisplayKind, SizeOrigin};
    use crate::views::calibrate::automatic::pattern_window::PatternMode;
    use crate::views::calibrate::automatic::reference::{Method, Reference};
    use crate::views::calibrate::automatic::wizard::CameraList;
    use crate::views::calibrate::automatic::worker::{
        Backend, Command, Event, Failure, FailureKind, SessionEvent, Worker,
    };

    /// The calibration page with a wizard in demo mode.
    fn open_wizard(
        cx: &mut TestAppContext,
    ) -> (WindowHandle<CalibrateAutomaticView>, Entity<Wizard>) {
        crate::test_app::start(cx);
        let mut wizard = None;
        let window = cx.add_window(|window, cx| {
            let state = cx.new(|cx| {
                let mut state = Wizard::new(
                    Some(CalibrateArgs {
                        demo: true,
                        ..CalibrateArgs::default()
                    }),
                    window,
                    cx,
                );
                state.stop_startup_io();
                state
            });
            wizard = Some(state.clone());
            CalibrateAutomaticView::new(state, window, cx)
        });
        (window, wizard.expect("calibration view owns wizard"))
    }

    #[gpui::test]
    fn back_to_setup_preserves_active_save(cx: &mut TestAppContext) {
        let (window, wizard) = open_wizard(cx);
        cx.update_window(window.into(), |_, _, cx| {
            wizard.update(cx, |wizard, cx| {
                wizard.stage = Stage::Review;
                wizard.saving = true;
                wizard.save_task = Some(cx.spawn(async move |_, _| {
                    std::future::pending::<()>().await;
                }));
            });
            wizard.update(cx, Wizard::back_to_setup);
            wizard.update(cx, Wizard::begin_position);
            let wizard = wizard.read(cx);
            assert_eq!(wizard.stage, Stage::Review);
            assert!(wizard.saving);
            assert!(wizard.save_task.is_some());
        })
        .expect("test window remains open");
    }

    #[gpui::test]
    fn a_brightness_change_does_not_restart_the_camera_after_the_step(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            wizard.set_stage(Stage::Position, cx);
            wizard.set_color_exposure(5_000, cx);
            assert!(wizard.exposure_restart.is_some());
            assert!(!wizard.position_ready());
            wizard.measure_screen(cx);
            assert!(wizard.exposure_restart.is_none());
        });
    }

    #[gpui::test]
    fn measuring_uses_the_marker_brightness_on_the_slider(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        let (worker, commands) = Worker::without_thread();
        wizard.update(cx, |wizard, cx| {
            wizard.worker = Rc::new(worker);
            wizard.set_stage(Stage::Markers, cx);
            wizard.set_ir_exposure(400, cx);
            wizard.set_ir_exposure(500, cx);
            assert_eq!(commands.try_iter().count(), 0, "the slider still moves");

            wizard.measure_markers(cx);
            let sent: Vec<_> = commands.try_iter().collect();
            assert!(
                matches!(
                    sent[..],
                    [Command::SetIrExposure(500), Command::MeasureMarkers]
                ),
                "{sent:?}"
            );
            assert!(wizard.ir_exposure_change.is_none());
        });
    }

    /// What the camera thread would report, for the session that the wizard is in.
    fn report(wizard: &mut Wizard, event: SessionEvent, cx: &mut Context<Wizard>) {
        let session = wizard.session;
        wizard.on_event(Event::Session { session, event }, cx);
    }

    /// A wizard at the step for the first spot, and what it asks the camera thread for.
    fn at_first_spot(
        cx: &mut TestAppContext,
    ) -> (
        WindowHandle<CalibrateAutomaticView>,
        Entity<Wizard>,
        std::sync::mpsc::Receiver<Command>,
    ) {
        let (window, wizard) = open_wizard(cx);
        let (worker, commands) = Worker::without_thread();
        let demo = Backend::Demo {
            overscan_fraction: 0.0,
        };
        let cameras = demo.list().expect("the simulated camera");
        wizard.update(cx, |wizard, cx| {
            wizard.worker = Rc::new(worker);
            wizard.cameras = CameraList::Found(cameras);
            wizard.begin_position(cx);
        });
        (window, wizard, commands)
    }

    /// Whether the last camera session that was asked for goes on from finished spots.
    fn goes_on(commands: &std::sync::mpsc::Receiver<Command>) -> Option<bool> {
        let opened = commands.try_iter().filter_map(|command| match command {
            Command::Open { request, .. } => Some(request.keep_spots),
            _ => None,
        });
        opened.last()
    }

    #[gpui::test]
    fn a_depth_camera_measures_from_three_spots(cx: &mut TestAppContext) {
        let (_window, wizard, commands) = at_first_spot(cx);
        wizard.update(cx, |wizard, cx| {
            assert_eq!(goes_on(&commands), Some(false));
            for (place, spots) in [(Place::Middle, 0), (Place::Left, 1), (Place::Right, 2)] {
                assert_eq!(wizard.stage, Stage::Position);
                assert_eq!((wizard.place(), wizard.step), (Some(place), 1 + spots));
                report(wizard, SessionEvent::Opened { spots }, cx);
                report(wizard, SessionEvent::ScreenMeasured, cx);
                assert_eq!((wizard.stage, wizard.step), (Stage::Markers, 1 + spots));
                goes_on(&commands);
                report(wizard, SessionEvent::MarkersMeasured, cx);
                let asked: Vec<_> = commands.try_iter().collect();
                if spots < 2 {
                    assert!(matches!(asked[..], [Command::KeepSpot]), "{asked:?}");
                    report(wizard, SessionEvent::SpotKept(spots + 1), cx);
                    assert_eq!(goes_on(&commands), Some(true));
                } else {
                    assert!(matches!(asked[..], [Command::Finish]), "{asked:?}");
                }
            }
        });
    }

    #[gpui::test]
    fn one_spot_is_enough_if_asked_for(cx: &mut TestAppContext) {
        let (_window, wizard, commands) = at_first_spot(cx);
        wizard.update(cx, |wizard, cx| {
            for kind in [DisplayKind::Flat, DisplayKind::Projector] {
                wizard.set_kind(kind, cx);
                assert!(!wizard.one_spot(), "{kind:?} starts with three");
                wizard.set_one_spot(true, cx);
                wizard.begin_position(cx);
                assert_eq!(wizard.place(), None);
                goes_on(&commands);
                report(wizard, SessionEvent::MarkersMeasured, cx);
                let asked: Vec<_> = commands.try_iter().collect();
                assert!(matches!(asked[..], [Command::Finish]), "{asked:?}");
            }
        });
    }

    #[gpui::test]
    fn finished_spots_stay_when_the_next_one_fails(cx: &mut TestAppContext) {
        let (_window, wizard, commands) = at_first_spot(cx);
        let failure = |kind, camera_open| {
            SessionEvent::Failed(Failure {
                kind,
                details: "It failed.".into(),
                camera_open,
                size_origin: None,
            })
        };
        wizard.update(cx, |wizard, cx| {
            report(wizard, SessionEvent::SpotKept(1), cx);
            goes_on(&commands);
            wizard.restart_camera(cx);
            assert_eq!(
                goes_on(&commands),
                Some(true),
                "after changing the brightness"
            );
            for (kind, camera_open) in [
                (FailureKind::ScreenDots, true),
                (FailureKind::CameraLost, false),
                (FailureKind::SpotsUncertain, true),
            ] {
                report(wizard, failure(kind, camera_open), cx);
                assert_eq!(wizard.stage, Stage::Problem);
                wizard.retry(cx);
                assert_eq!(wizard.place(), Some(Place::Left), "{kind:?}");
                assert_eq!(goes_on(&commands), Some(true), "{kind:?}");
            }

            report(wizard, failure(FailureKind::SpotsDisagree, true), cx);
            wizard.retry(cx);
            assert_eq!(wizard.place(), Some(Place::Middle));
            assert_eq!(goes_on(&commands), Some(false));

            // Another camera can't use what the first one measured.
            report(wizard, SessionEvent::SpotKept(1), cx);
            assert_eq!(wizard.step, 2);
            report(wizard, SessionEvent::Opened { spots: 0 }, cx);
            assert_eq!((wizard.place(), wizard.step), (Some(Place::Middle), 1));
        });
    }

    #[gpui::test]
    fn a_calibration_keeps_the_display_it_started_on(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            let attached = wizard.selected.clone().expect("the test display");
            // The display this one was started on has turned off, so the choice moved on.
            let mut started_on = attached.clone();
            started_on.id = gpui::DisplayId::new(77);
            started_on.key.name = Some("Projector".into());
            wizard.selected = Some(started_on.clone());
            wizard.remembered_screen = Some(ScreenId::new(1));
            wizard.stage = Stage::Review;

            wizard.sync_selection(cx);
            assert_eq!(wizard.selected, Some(started_on));
            assert_eq!(wizard.selected_monitor_name(), "Projector");
            assert_eq!(wizard.screen_id(), ScreenId::new(1));

            wizard.back_to_setup(cx);
            assert_eq!(wizard.selected, Some(attached));
            assert_eq!(wizard.screen_id(), ScreenId::new(0));
        });
    }

    #[gpui::test]
    fn a_failure_during_the_countdown_shows_the_page_again(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            wizard.begin_position(cx);
            assert!(wizard.same_monitor);
            assert!(!wizard.is_hidden());
            assert!(wizard.open_pattern(PatternMode::Countdown(5), cx));
            assert!(wizard.is_hidden());
            wizard.problem(
                Failure {
                    kind: FailureKind::CameraLost,
                    details: "The camera stopped.".into(),
                    camera_open: false,
                    size_origin: None,
                },
                cx,
            );
            assert_eq!(wizard.stage, Stage::Problem);
            assert!(!wizard.is_hidden());
        });
    }

    #[gpui::test]
    fn another_display_does_not_get_the_answers_for_the_last_one(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            let attached = wizard.selected.clone().expect("the test display");
            let answer = |wizard: &mut Wizard| {
                wizard.screen_choice = Some(ScreenId::new(3));
                wizard.size_text = "65".into();
                wizard.kind_choice = Some(DisplayKind::Projector);
                wizard.power_choice = Some(MarkerPower::High);
            };
            let blank = |wizard: &Wizard, cx: &App| {
                assert_eq!(wizard.screen_id(), ScreenId::new(0));
                assert!(wizard.entered().is_ok_and(|size| size.is_none()));
                assert_eq!(wizard.kind(), DisplayKind::Flat);
                assert_eq!(wizard.marker_power(cx), MarkerPower::Low);
            };

            // The command line gives its answers before it chooses the display.
            let mut other = attached.clone();
            other.id = gpui::DisplayId::new(77);
            wizard.selected = Some(other.clone());
            wizard.setup_ready = false;
            answer(wizard);
            wizard.sync_selection(cx);
            assert_eq!(wizard.selected, Some(attached.clone()));
            assert_eq!(wizard.screen_id(), ScreenId::new(3));

            wizard.setup_ready = true;
            let mut resized = attached;
            resized.key.width /= 2;
            wizard.selected = Some(resized);
            wizard.sync_selection(cx);
            assert_eq!(
                wizard.screen_id(),
                ScreenId::new(3),
                "it is the same display"
            );

            wizard.selected = Some(other);
            wizard.sync_selection(cx);
            blank(wizard, cx);

            answer(wizard);
            wizard.calibrate_another(cx);
            blank(wizard, cx);
        });
    }

    #[gpui::test]
    fn setup_waits_for_the_saved_calibrations(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            wizard.setup_ready = false;
            wizard.ui_state = Some(UiState::default());
            let workspace = wizard.workspace.clone();
            for loading in [true, false] {
                workspace.update(cx, |workspace, _| workspace.calibration_loading = loading);
                wizard.sync_calibrations(cx);
                assert_eq!(wizard.setup_ready, !loading);
            }
        });
    }

    #[gpui::test]
    fn settings_that_arrive_late_do_not_replace_a_choice(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, _| {
            let remembered = |on| {
                let mut state = UiState::default();
                state.prefer_camera_size = on;
                Some(state)
            };
            wizard.ui_state = remembered(true);
            assert!(wizard.prefer_camera_size());
            wizard.camera_size_choice = Some(false);
            assert!(!wizard.prefer_camera_size());
            wizard.camera_size_choice = Some(true);
            wizard.ui_state = remembered(false);
            assert!(wizard.prefer_camera_size());
        });
    }

    #[gpui::test]
    fn setup_names_the_size_that_the_calibration_uses(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, _| {
            let display = wizard.selected.clone().expect("the test display");
            let reading = Reference {
                method: Method::Tape,
                mm_per_px: 0.5,
            };
            for kind in [DisplayKind::Flat, DisplayKind::Projector] {
                wizard.kind_choice = Some(kind);
                wizard.reference = None;
                wizard.size_text.clear();
                assert_eq!(wizard.size_origin(), None);

                wizard.reference = Some((display.clone(), reading));
                assert_eq!(wizard.size_origin(), Some(SizeOrigin::Reference));

                wizard.size_text = "65".into();
                assert_eq!(wizard.size_origin(), Some(SizeOrigin::Entered));
                let plan = wizard.size_plan().expect("a display is chosen");
                assert_eq!(plan.origin, wizard.size_origin());

                // The first digit of a size isn't a size yet.
                wizard.size_text = "6".into();
                assert_eq!(wizard.size_origin(), Some(SizeOrigin::Entered));
            }
        });
    }

    #[gpui::test]
    fn a_hand_measurement_ends_with_the_resolution_it_was_made_at(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            let measured = wizard.selected.clone().expect("the test display");
            let reading = Reference {
                method: Method::Card,
                mm_per_px: 0.5,
            };
            wizard.on_measure_event(&HandMeasureEvent::Applied(measured.clone(), reading), cx);
            assert_eq!(wizard.reference(), Some(reading));

            let mut resized = measured.clone();
            resized.key.width /= 2;
            resized.key.height /= 2;
            wizard.selected = Some(resized);
            assert_eq!(wizard.reference(), None);
            assert_eq!(wizard.size_origin(), None);

            // The display is the same one when it moves on the desktop.
            let mut moved = measured;
            moved.key.x += 100;
            wizard.selected = Some(moved);
            assert_eq!(wizard.reference(), Some(reading));
        });
    }

    fn from_phone(error_m: f64) -> Solved {
        let marker = |x: f64, y: f64| nalgebra::Point3::new(x, y, 0.0);
        Solved {
            size_m: [1.6, 0.9],
            surface: None,
            down: None,
            markers_m: [
                marker(0.0, 0.0),
                marker(0.8, 0.0),
                marker(1.6, 0.0),
                marker(0.0, 0.9),
                marker(0.8, 0.9),
                marker(1.6, 0.9),
            ],
            accuracy: Some(Accuracy {
                error_m,
                rms_px: 0.5,
                spread_deg: 60.0,
            }),
            photo: None,
        }
    }

    #[gpui::test]
    fn a_phone_result_outlives_its_dots(cx: &mut TestAppContext) {
        let (window, wizard) = open_wizard(cx);
        for stage in [Stage::Review, Stage::Phone] {
            // The dots are on another display, so they stay up beside the result.
            wizard.update(cx, |wizard, cx| {
                wizard.take_solved(&from_phone(0.001), false, cx);
                let dots = PatternMode::Phone {
                    url: Some("https://example.com".into()),
                };
                assert!(wizard.open_pattern(dots, cx));
                wizard.set_stage(stage, cx);
            });
            cx.run_until_parked();
            for open in cx.windows() {
                if open != window.into() {
                    open.update(cx, |_, window, _| window.remove_window())
                        .expect("the dots are shown");
                }
            }
            cx.run_until_parked();
            wizard.read_with(cx, |wizard, _| {
                assert_eq!(wizard.stage, Stage::Review);
                assert!(wizard.review.is_some());
                assert!(!wizard.shows_dots(), "or they couldn't be shown again");
            });
        }
    }

    #[gpui::test]
    fn enter_saves_only_a_good_phone_result(cx: &mut TestAppContext) {
        let (_window, wizard) = open_wizard(cx);
        wizard.update(cx, |wizard, cx| {
            wizard.take_solved(&from_phone(0.001), false, cx);
            assert_eq!(wizard.can_save(), wizard.main_action().is_some());
            wizard.demo = false;
            assert_eq!(wizard.main_action(), Some(MainAction::Save));
            wizard.take_solved(&from_phone(0.0035), false, cx);
            assert_eq!(wizard.main_action(), None);
        });
    }

    #[gpui::test]
    fn keys_work_after_a_button_led_to_the_next_page(cx: &mut TestAppContext) {
        let (window, wizard) = open_wizard(cx);
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                // The button is on the page that goes away.
                let button = cx.focus_handle();
                window.focus(&button, cx);
            })
            .expect("test window remains open");
        wizard.update(cx, |wizard, cx| wizard.set_stage(Stage::Phone, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes(window.into(), "escape");
        wizard.read_with(cx, |wizard, _| assert_eq!(wizard.stage, Stage::Setup));
    }

    #[gpui::test]
    fn a_page_opens_at_its_top(cx: &mut TestAppContext) {
        let (window, wizard) = open_wizard(cx);
        cx.run_until_parked();
        let offset = |cx: &mut TestAppContext| {
            let view = window.read_with(cx, |view, _| view.scroll.offset().y);
            view.expect("test window remains open")
        };
        window
            .update(cx, |view, _, cx| {
                view.scroll.set_offset(point(px(0.0), px(-120.0)));
                cx.notify();
            })
            .expect("test window remains open");
        cx.run_until_parked();
        assert_eq!(offset(cx), px(-120.0), "Setup is longer than the window");
        wizard.update(cx, |wizard, cx| wizard.set_stage(Stage::Position, cx));
        cx.run_until_parked();
        assert_eq!(offset(cx), px(0.0));
    }

    #[gpui::test]
    fn enter_on_a_focused_button_is_not_the_main_action(cx: &mut TestAppContext) {
        let (window, _wizard) = open_wizard(cx);
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                assert!(view.enter_is_free(window, cx));
                let button = cx.focus_handle();
                window.focus(&button, cx);
                assert!(!view.enter_is_free(window, cx));
            })
            .expect("test window remains open");
    }
}
