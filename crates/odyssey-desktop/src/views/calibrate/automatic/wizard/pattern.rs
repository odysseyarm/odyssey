//! The pattern window the wizard puts on the target monitor.

use gpui::{App, Context, Window};

use super::{Stage, Wizard, picture_of};
use crate::views::calibrate::automatic::hand_measure::WRONG_MONITOR_ADVICE;
use crate::views::calibrate::automatic::pattern_window::{PatternEvent, PatternLoss, PatternMode};

impl Wizard {
    pub(super) fn open_pattern(&mut self, mode: PatternMode, cx: &mut Context<Self>) -> bool {
        let picture = picture_of(self.kind());
        self.selected
            .as_ref()
            .is_some_and(|monitor| self.pattern.open(monitor, picture, mode, cx))
    }

    /// Whether the pattern would cover the wizard's own window.
    pub(super) fn pattern_covers_host(&self, cx: &App) -> bool {
        self.selected
            .as_ref()
            .is_some_and(|display| self.pattern.covers_host(display, cx))
    }

    /// Takes the pattern down, and brings the wizard back in front if the pattern covered it.
    pub(super) fn close_pattern(&mut self, cx: &mut Context<Self>) {
        if self.is_hidden() {
            self.pattern.focus_host(cx);
        }
        self.pattern.close(cx);
        cx.notify();
    }

    /// Reacts to the pattern window being lost.
    ///
    /// Without the pattern window, or with it on the wrong monitor, there is
    /// nothing valid for the camera to look at, so the calibration stops.
    pub(super) fn on_pattern_event(
        &mut self,
        event: PatternEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PatternEvent::Lost(loss) = event else {
            return;
        };
        match self.stage {
            // The photos are taken. Taking them again shows the pattern again.
            Stage::Review => return self.close_pattern(cx),
            Stage::Phone if self.review.is_some() => {
                self.close_pattern(cx);
                return self.leave_photos(cx);
            }
            // The phone may show a code to type in.
            Stage::Phone if loss == PatternLoss::Closed => return self.close_pattern(cx),
            _ => {}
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
