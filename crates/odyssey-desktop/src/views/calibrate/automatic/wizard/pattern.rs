//! The pattern window the wizard puts on the target monitor.

use gpui::{App, Context};
use odyssey_autocalib::pattern::Pattern;

use super::{Stage, Wizard};
use crate::views::calibrate::automatic::hand_measure::WRONG_MONITOR_ADVICE;
use crate::views::calibrate::automatic::pattern_window::{
    self, PatternEvent, PatternLoss, PatternMode,
};

impl Wizard {
    /// Whether a fullscreen picture on the selected monitor would cover (part
    /// of) the wizard's own window.
    pub(super) fn pattern_covers_host(&self, cx: &App) -> bool {
        let Some(display) = self
            .monitors
            .read(cx)
            .selected_display()
            .and_then(|id| cx.find_display(id))
        else {
            return false;
        };
        pattern_window::covers_window(self.host_bounds, self.host_display, display.as_ref())
    }

    pub(super) fn open_pattern(&mut self, mode: PatternMode, cx: &mut Context<Self>) -> bool {
        let (Some(monitor), Some(aspect)) = (self.selected.clone(), self.aspect()) else {
            return false;
        };
        let Some(opened) = pattern_window::open(
            monitor.id,
            (monitor.key.width, monitor.key.height),
            if matches!(mode, PatternMode::Phone { .. }) {
                Pattern::with_code(aspect)
            } else {
                Pattern::new(aspect)
            },
            mode,
            self.pattern_loss.clone(),
            cx,
        ) else {
            return false;
        };
        if let Some(previous) = self.pattern.replace(opened) {
            previous.close(cx);
        }
        cx.notify();
        true
    }

    pub(super) fn close_pattern(&mut self, cx: &mut Context<Self>) {
        if let Some(pattern) = self.pattern.take() {
            pattern.close(cx);
            cx.notify();
        }
    }

    pub(super) fn show(&self, mode: PatternMode, cx: &mut App) {
        if let Some(display) = &self.pattern {
            display.show(mode, cx);
        }
    }

    /// Brings the wizard's window to the front.
    pub(super) fn focus_host(&self, cx: &mut Context<Self>) {
        let host = self.host;
        // Deferred: this may run inside an update of the host window.
        cx.defer(move |cx| {
            let _ = host.update(cx, |_, window, _| crate::window_visibility::raise(window));
        });
    }

    /// Reacts to the pattern window being lost.
    ///
    /// Without the pattern window, or with it on the wrong monitor, there is
    /// nothing valid for the camera to look at, so the calibration stops.
    pub(super) fn on_pattern_event(&mut self, event: PatternEvent, cx: &mut Context<Self>) {
        let PatternEvent::Lost(loss) = event else {
            return;
        };
        if self.pattern.is_none() {
            return;
        }
        if self.stage == Stage::Review {
            // The photos are taken. Taking them again shows the pattern again.
            self.pattern = None;
            return;
        }
        if self.stage == Stage::Phone && self.phone_result.is_some() {
            self.leave_photos(cx);
            return;
        }
        if self.stage == Stage::Phone && matches!(loss, PatternLoss::Closed) {
            self.leave_dots(cx);
            return;
        }
        tracing::info!("pattern window lost ({loss:?}); stopping the calibration");
        self.back_to_setup(cx);
        self.note(
            match loss {
                PatternLoss::Closed => {
                    "Calibration stopped because the pattern window was closed. To start again, select Next."
                        .into()
                }
                PatternLoss::WrongMonitor => WRONG_MONITOR_ADVICE.into(),
            },
            cx,
        );
    }
}
