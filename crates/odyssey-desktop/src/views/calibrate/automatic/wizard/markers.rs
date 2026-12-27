//! The marker stages and the exposure controls.

use std::time::Duration;

use gpui::Context;

use super::{Stage, Wizard};
use crate::views::calibrate::automatic::pattern_window::PatternMode;
use crate::views::calibrate::automatic::settings::{COLOR_EXPOSURE_RANGE_US, IR_EXPOSURE_RANGE_US};
use crate::views::calibrate::automatic::worker::{Command, Mode};

/// How long the brightness slider rests before the stream restarts with it.
const COLOR_EXPOSURE_DEBOUNCE: Duration = Duration::from_millis(450);
/// How long the marker brightness slider rests before the camera follows it. Each change costs the
/// camera a few frames to settle.
const IR_EXPOSURE_DEBOUNCE: Duration = Duration::from_millis(200);

impl Wizard {
    pub(crate) fn measure_markers(&mut self, cx: &mut Context<Self>) {
        self.progress = None;
        self.set_stage(Stage::MeasuringMarkers, cx);
        self.send(Command::MeasureMarkers, cx);
    }

    pub(crate) fn set_ir_exposure(&mut self, us: u32, cx: &mut Context<Self>) {
        self.ir_exposure = us.clamp(*IR_EXPOSURE_RANGE_US.start(), *IR_EXPOSURE_RANGE_US.end());
        self.ir_exposure_change = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(IR_EXPOSURE_DEBOUNCE).await;
            let _ = this.update(cx, Self::finish_ir_exposure_change);
        }));
        cx.notify();
    }

    /// Sends a changed marker brightness to the camera, if it still waits for the slider.
    pub(super) fn finish_ir_exposure_change(&mut self, cx: &mut Context<Self>) {
        if self.ir_exposure_change.take().is_some() {
            self.send(Command::SetIrExposure(self.ir_exposure), cx);
        }
    }

    pub(crate) fn set_color_exposure(&mut self, us: u32, cx: &mut Context<Self>) {
        self.color_exposure = us.clamp(
            *COLOR_EXPOSURE_RANGE_US.start(),
            *COLOR_EXPOSURE_RANGE_US.end(),
        );
        // Each movement of the slider starts the wait again, and leaving the step ends it.
        self.exposure_restart = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(COLOR_EXPOSURE_DEBOUNCE)
                .await;
            let _ = this.update(cx, |this, cx| {
                this.restart_camera(cx);
                this.exposure_restart = None;
            });
        }));
        cx.notify();
    }

    pub(super) fn enter_markers(&mut self, cx: &mut Context<Self>) {
        self.markers = None;
        // The screen goes black so nothing but the markers is lit. When the
        // wizard shares the monitor, the pattern window steps away instead and
        // the wizard itself is what the monitor shows.
        if self.same_monitor {
            self.close_pattern(cx);
        } else {
            self.pattern.show(PatternMode::Black, cx);
        }
        self.set_stage(Stage::Markers, cx);
        self.send(Command::SetMode(Mode::Markers), cx);
    }
}
