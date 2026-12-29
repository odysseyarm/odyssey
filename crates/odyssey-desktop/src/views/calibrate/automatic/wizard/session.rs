//! Camera sessions and the Position and Measuring stages.

use std::time::{Duration, Instant};

use gpui::Context;
use odyssey_autocalib::camera::CaptureSettings;
use odyssey_autocalib::session::SessionOptions;
use odyssey_phone_capture::Way;

use super::{COUNTDOWN_SECONDS, READY_HOLD, SETTLE_TIMEOUT, Stage, Wizard, picture_of};
use crate::views::calibrate::automatic::method::Method;
use crate::views::calibrate::automatic::pattern_window::PatternMode;
use crate::views::calibrate::automatic::worker::{Command, Failure, FailureKind, OpenRequest};

impl Wizard {
    fn open_request(&self, pattern_visible: bool, keep_spots: bool) -> Option<OpenRequest> {
        let defaults = SessionOptions::default();
        let plan = self.size_plan()?;
        Some(OpenRequest {
            camera: self.camera()?,
            settings: CaptureSettings {
                color_exposure_us: self.color_exposure,
                ..CaptureSettings::default()
            },
            aspect: self.selected.as_ref()?.aspect()?,
            options: SessionOptions {
                picture: picture_of(self.kind()),
                ir_exposure_us: self.ir_exposure,
                known_size: plan.known_size,
                require_visible_edges: plan.require_visible_edges,
                ..defaults
            },
            pattern_visible,
            size_origin: plan.origin,
            keep_spots,
        })
    }

    /// Opens a fresh camera session, which goes on from the finished spots. Events of earlier
    /// sessions are ignored from here on.
    fn start_session(&mut self, pattern_visible: bool, cx: &mut Context<Self>) {
        let Some(request) = self.open_request(pattern_visible, self.spots > 0) else {
            return;
        };
        self.session += 1;
        self.preview = None;
        self.markers = None;
        self.progress = None;
        self.failure = None;
        self.restarting = true;
        cx.notify();
        let session = self.session;
        self.send(Command::Open { session, request }, cx);
    }

    /// Restarts the stream with the current exposure settings.
    pub(super) fn restart_camera(&mut self, cx: &mut Context<Self>) {
        self.start_session(self.pattern.window().is_some(), cx);
    }

    /// Starts measuring with the depth camera, from the first spot.
    pub(crate) fn begin_position(&mut self, cx: &mut Context<Self>) {
        if !self.saving {
            self.spots = 0;
        }
        self.position(cx);
    }

    /// Enters Position for the next spot: the pattern goes up on the target monitor and the
    /// camera starts. If that monitor is the one the wizard is on, the pattern
    /// would hide the wizard, so the pattern waits for the countdown instead.
    pub(super) fn position(&mut self, cx: &mut Context<Self>) {
        if self.selected.is_none() || self.saving {
            return;
        }
        self.cancel_flow();
        self.close_pattern(cx);
        self.notes.clear();
        self.method_choice = Some(Method::DepthCamera);
        self.phone = None;
        let covered = self.pattern_covers_host(cx);
        self.same_monitor = covered;
        self.set_stage(Stage::Position, cx);
        if !covered && !self.open_pattern(PatternMode::Pattern, cx) {
            self.problem(
                Failure {
                    kind: FailureKind::Internal,
                    details: "Couldn't open the pattern on the chosen display. Select Back to Setup, then check \"Which display?\".".into(),
                    camera_open: false,
                    size_origin: None,
                },
                cx,
            );
            return;
        }
        self.start_session(!covered, cx);
    }

    /// Which way the camera has to go to get to the spot that is measured now.
    pub(crate) fn way(&self) -> Option<Way> {
        self.place()?.way(self.preview.as_ref()?.side_deg?)
    }

    /// Whether Next is available: the pattern has read "ready" long enough, at the brightness the
    /// slider shows and from the right place.
    pub(crate) fn position_ready(&self) -> bool {
        self.exposure_restart.is_none()
            && self.way().is_none()
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.ready_for >= READY_HOLD)
    }

    pub(crate) fn measure_screen(&mut self, cx: &mut Context<Self>) {
        self.progress = None;
        self.set_stage(Stage::Measuring, cx);
        self.send(Command::MeasureScreen, cx);
    }

    /// Same-monitor mode: cover this window with the fullscreen picture, count
    /// down, show the pattern, wait for the camera to settle and measure, with
    /// the wizard behind the picture until the measurement is done. The window
    /// is not minimized, so it stays mapped and keeps receiving events.
    pub(crate) fn start_countdown(&mut self, cx: &mut Context<Self>) {
        self.cancel_flow();
        self.flow = Some(cx.spawn(async move |this, cx| {
            let opened = this.update(cx, |this, cx| {
                if !this.open_pattern(PatternMode::Countdown(COUNTDOWN_SECONDS), cx) {
                    return false;
                }
                // The simulated camera draws the pattern only if it knows it is
                // up, so it restarts with the pattern shown.
                if this.demo {
                    this.start_session(true, cx);
                }
                true
            });
            if !matches!(opened, Ok(true)) {
                return;
            }
            for left in (1..=COUNTDOWN_SECONDS).rev() {
                if this
                    .update(cx, |this, cx| {
                        this.pattern.show(PatternMode::Countdown(left), cx);
                    })
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
            if this
                .update(cx, |this, cx| this.pattern.show(PatternMode::Pattern, cx))
                .is_err()
            {
                return;
            }

            let started = Instant::now();
            loop {
                match this.update(cx, |this, _| this.position_ready()) {
                    Ok(false) if started.elapsed() < SETTLE_TIMEOUT => {}
                    Ok(_) => break,
                    Err(_) => return,
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let _ = this.update(cx, Self::measure_screen);
        }));
    }

    pub(super) fn cancel_flow(&mut self) {
        self.flow = None;
    }
}
