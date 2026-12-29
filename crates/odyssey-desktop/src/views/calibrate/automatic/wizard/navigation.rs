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
mod tests;
