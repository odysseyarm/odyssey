//! The wizard's side of the tape and card helper: what it opens for, and what
//! it does with the reading. The helper itself is [`HandMeasure`].

use gpui::Context;
use odyssey_autocalib::session::KnownSize;

use super::Wizard;
use crate::views::calibrate::automatic::hand_measure::{HandMeasureEvent, Target, stopped_advice};
use crate::views::calibrate::automatic::kind::DisplayKind;
use crate::views::calibrate::automatic::reference::{Method, Reference};

impl Wizard {
    /// The hand measurement of the selected display. It is the size of one pixel, so it says
    /// nothing about another resolution.
    pub(crate) fn reference(&self) -> Option<Reference> {
        let (monitor, reference) = self.reference.as_ref()?;
        monitor
            .same_pixels(self.selected.as_ref()?)
            .then_some(*reference)
    }

    /// The whole picture's size from the hand measurement.
    pub(super) fn reference_size(&self) -> Option<KnownSize> {
        let key = &self.selected.as_ref()?.key;
        Some(self.reference()?.known_size(key.width, key.height))
    }

    /// Width and height in meters that a flat screen reports for itself, when
    /// it reported a usable size. A projector's own report says nothing true
    /// about the picture.
    pub(crate) fn panel_size_m(&self) -> Option<[f64; 2]> {
        if self.kind() != DisplayKind::Flat {
            return None;
        }
        match self.finding.as_ref()?.known_size()? {
            KnownSize::Dimensions { width_m, height_m } => Some([width_m, height_m]),
            KnownSize::Diagonal { .. } => None,
        }
    }

    /// Opens the helper for the selected display.
    pub(crate) fn open_helper(&mut self, method: Method, cx: &mut Context<Self>) {
        let Some(monitor) = self.selected.clone() else {
            self.measure.update(cx, |measure, cx| {
                measure.fail("First, choose a display under \"Which display?\".", cx);
            });
            return;
        };
        let target = Target {
            panel_size_m: self.panel_size_m(),
            projected: self.kind() == DisplayKind::Projector,
        };
        self.close_pattern(cx);
        self.measure
            .update(cx, |measure, cx| measure.open(method, monitor, target, cx));
    }

    /// Takes the helper's reading as the screen's size, or says why the picture was lost.
    pub(super) fn on_measure_event(&mut self, event: &HandMeasureEvent, cx: &mut Context<Self>) {
        match event {
            HandMeasureEvent::Applied(monitor, reading) => {
                self.reference = Some((monitor.clone(), *reading));
                // A hand measurement replaces anything typed before it.
                self.size_text.clear();
                self.manual_size = false;
                cx.notify();
            }
            HandMeasureEvent::Stopped(loss) => self.note(stopped_advice(*loss).into(), cx),
        }
    }

    pub(crate) fn clear_reference(&mut self, cx: &mut Context<Self>) {
        self.reference = None;
        cx.notify();
    }

    /// From the review, when the camera and the declared size disagree: back
    /// to Setup with the tape ready, to settle which one is right.
    pub(crate) fn check_by_hand(&mut self, cx: &mut Context<Self>) {
        self.back_to_setup(cx);
        self.open_helper(Method::Tape, cx);
    }
}
