//! One tracker's state in the zero window: whether a shot is armed, the operation in flight, the
//! alignment, and the last error.
//!
//! The transitions here depend on neither the window nor the device's transport.

use crate::workspace::Alignment;

pub(super) const MAX_SHOT_DELAY_MS: u16 = 1023;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Apply,
    Save,
    Reset,
    Clear,
    /// Puts back what the last `Reset` or `Clear` replaced.
    Undo,
}

impl Operation {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Apply => "Zeroing…",
            Self::Save => "Saving zero…",
            Self::Reset => "Going back to the saved zero…",
            Self::Clear => "Removing zero…",
            Self::Undo => "Putting the zero back…",
        }
    }
}

pub(super) struct Failure {
    pub(super) message: String,
    pub(super) unknown: bool,
}

#[derive(Clone, Copy)]
struct Replaced {
    alignment: Alignment,
    unsaved: bool,
}

pub(super) struct DeviceState {
    pub(super) armed: bool,
    pub(super) pending: Option<Operation>,
    pub(super) alignment: Alignment,
    pub(super) unsaved: bool,
    pub(super) unknown: bool,
    pub(super) error: Option<String>,
    pub(super) retry: Option<Operation>,
    pub(super) notice: Option<&'static str>,
    /// The state that a reset or removal replaced, while it can be undone.
    replaced: Option<Replaced>,
    shot_delay: u16,
    shot_delay_revision: u64,
}

impl DeviceState {
    pub(super) fn new(alignment: Alignment) -> Self {
        Self {
            armed: false,
            pending: None,
            alignment,
            unsaved: alignment == Alignment::Applied,
            unknown: false,
            error: None,
            retry: None,
            notice: None,
            replaced: None,
            shot_delay: 0,
            shot_delay_revision: 0,
        }
    }

    pub(super) fn arm(&mut self, ready: bool) {
        if ready && self.pending.is_none() {
            self.armed = true;
            self.error = None;
            self.retry = None;
            self.notice = None;
        }
    }

    pub(super) fn cancel(&mut self, message: &'static str) {
        if self.armed {
            self.armed = false;
            self.notice = Some(message);
        }
    }

    pub(super) fn begin(&mut self, operation: Operation) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.armed = false;
        self.pending = Some(operation);
        self.error = None;
        self.retry = None;
        self.notice = None;
        true
    }

    pub(super) fn finish(&mut self, operation: Operation, result: Result<(), Failure>) {
        self.pending = None;
        match result {
            Ok(()) => {
                let before = Replaced {
                    alignment: self.alignment,
                    unsaved: self.unsaved,
                };
                let undoable =
                    matches!(operation, Operation::Reset | Operation::Clear) && !self.unknown;
                let replaced = std::mem::replace(&mut self.replaced, undoable.then_some(before));
                self.unknown = false;
                self.alignment = match operation {
                    Operation::Apply => Alignment::Applied,
                    Operation::Save => Alignment::Saved,
                    Operation::Reset | Operation::Clear => Alignment::NotVerified,
                    Operation::Undo => {
                        replaced.map_or(Alignment::NotVerified, |replaced| replaced.alignment)
                    }
                };
                self.unsaved = match operation {
                    Operation::Apply | Operation::Clear => true,
                    Operation::Save | Operation::Reset => false,
                    Operation::Undo => replaced.is_some_and(|replaced| replaced.unsaved),
                };
                self.notice = Some(match operation {
                    Operation::Apply => {
                        "Zero set. To confirm, aim at the center of the target again. If the red crosshair is on the center, select Save zero. If not, zero again."
                    }
                    Operation::Save => "Zero saved.",
                    Operation::Reset => "The tracker is back to the zero you last saved.",
                    Operation::Clear => {
                        "Zero removed. Select Save zero to keep it removed, or zero again."
                    }
                    Operation::Undo => "The zero is back.",
                });
            }
            Err(failure) => {
                if failure.unknown {
                    self.replaced = None;
                    self.alignment = Alignment::NotVerified;
                    self.unknown = true;
                    self.unsaved = true;
                }
                self.error = Some(failure.message);
                if operation == Operation::Undo {
                    // The hub has nothing left to put back, so another try would fail too.
                    self.replaced = None;
                } else {
                    self.retry = Some(operation);
                }
            }
        }
    }

    /// A calibration has saved a new zero on the tracker, so nothing said here about the one
    /// before is true any more.
    pub(super) fn saved_elsewhere(&mut self) {
        self.alignment = Alignment::Saved;
        self.unsaved = false;
        self.unknown = false;
        self.error = None;
        self.retry = None;
        self.notice = None;
    }

    /// Whether the last change to the zero can be undone.
    pub(super) fn can_undo(&self) -> bool {
        self.replaced.is_some() && self.pending.is_none()
    }

    /// Whether something here is lost when the app closes.
    pub(super) fn has_unsaved_zero(&self) -> bool {
        self.unsaved || self.unknown || self.pending.is_some()
    }

    pub(super) fn shot_delay_ms(&self) -> u16 {
        self.shot_delay
    }

    pub(super) fn set_shot_delay_ms(&mut self, delay_ms: u16) {
        self.shot_delay = delay_ms;
        self.shot_delay_revision = self.shot_delay_revision.wrapping_add(1);
    }

    pub(super) fn shot_delay_revision(&self) -> u64 {
        self.shot_delay_revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_apply_never_advances_to_save() {
        let mut state = DeviceState::new(Alignment::NotVerified);
        state.arm(true);
        assert!(state.begin(Operation::Apply));
        assert!(!state.armed);
        state.finish(
            Operation::Apply,
            Err(Failure {
                message: "No valid pose".into(),
                unknown: false,
            }),
        );
        assert_eq!(state.alignment, Alignment::NotVerified);
        assert!(!state.unsaved);
        assert_eq!(state.retry, Some(Operation::Apply));
    }

    #[test]
    fn apply_requires_acknowledgement_and_failed_save_preserves_unsaved_zero() {
        let mut state = DeviceState::new(Alignment::NotVerified);
        state.begin(Operation::Apply);
        assert_eq!(state.alignment, Alignment::NotVerified);
        assert!(state.has_unsaved_zero());
        state.finish(Operation::Apply, Ok(()));
        assert_eq!(state.alignment, Alignment::Applied);
        state.begin(Operation::Save);
        state.finish(
            Operation::Save,
            Err(Failure {
                message: "Write failed".into(),
                unknown: false,
            }),
        );
        assert_eq!(state.alignment, Alignment::Applied);
        assert!(state.has_unsaved_zero());
        assert!(state.error.is_some());
        state.begin(Operation::Save);
        state.finish(Operation::Save, Ok(()));
        assert_eq!(state.alignment, Alignment::Saved);
        assert!(!state.has_unsaved_zero());
    }

    #[test]
    fn a_zero_saved_by_a_calibration_settles_an_unsaved_one() {
        for result in [
            Ok(()),
            Err(Failure {
                message: "Disconnected".into(),
                unknown: true,
            }),
        ] {
            let mut state = DeviceState::new(Alignment::NotVerified);
            state.begin(Operation::Apply);
            state.finish(Operation::Apply, result);
            assert!(state.has_unsaved_zero());
            state.saved_elsewhere();
            assert_eq!(state.alignment, Alignment::Saved);
            assert!(!state.has_unsaved_zero());
            assert!(state.error.is_none());
        }
    }

    #[test]
    fn cancellation_prevents_capture_and_unready_tracker_cannot_arm() {
        let mut state = DeviceState::new(Alignment::NotVerified);
        state.arm(false);
        assert!(!state.armed);
        state.arm(true);
        state.cancel("Tracker disconnected. Capture cancelled.");
        assert!(!state.armed);
        assert!(state.pending.is_none());
    }

    #[test]
    fn unknown_result_invalidates_saved_alignment_and_protects_exit() {
        let mut state = DeviceState::new(Alignment::Saved);
        state.begin(Operation::Clear);
        state.finish(
            Operation::Clear,
            Err(Failure {
                message: "Disconnected".into(),
                unknown: true,
            }),
        );
        assert_eq!(state.alignment, Alignment::NotVerified);
        assert!(state.unknown);
        assert!(state.has_unsaved_zero());
    }

    #[test]
    fn clear_removal_needs_save_even_without_verified_alignment() {
        let mut state = DeviceState::new(Alignment::Saved);
        state.begin(Operation::Clear);
        state.finish(Operation::Clear, Ok(()));
        assert_eq!(state.alignment, Alignment::NotVerified);
        assert!(state.has_unsaved_zero());
        state.begin(Operation::Save);
        state.finish(Operation::Save, Ok(()));
        assert!(!state.has_unsaved_zero());
    }

    #[test]
    fn reset_returns_to_the_saved_zero_without_unsaved_changes() {
        let mut state = DeviceState::new(Alignment::Saved);
        state.begin(Operation::Apply);
        state.finish(Operation::Apply, Ok(()));
        assert!(state.unsaved);
        state.begin(Operation::Reset);
        state.finish(Operation::Reset, Ok(()));
        assert!(!state.unsaved);
        assert!(!state.has_unsaved_zero());
    }

    #[test]
    fn undo_brings_back_the_state_that_a_reset_or_removal_replaced() {
        for (start, operation) in [
            (Alignment::Applied, Operation::Reset),
            (Alignment::Saved, Operation::Clear),
        ] {
            let mut state = DeviceState::new(start);
            let unsaved = state.unsaved;
            assert!(!state.can_undo());
            state.begin(operation);
            state.finish(operation, Ok(()));
            // A shot that couldn't zero changed nothing.
            state.begin(Operation::Apply);
            state.finish(
                Operation::Apply,
                Err(Failure {
                    message: "No valid pose".into(),
                    unknown: false,
                }),
            );
            assert!(state.can_undo());
            state.begin(Operation::Undo);
            state.finish(Operation::Undo, Ok(()));
            assert_eq!((state.alignment, state.unsaved), (start, unsaved));
            assert!(!state.can_undo());
        }
    }

    #[test]
    fn an_undo_that_failed_is_not_offered_again() {
        let mut state = DeviceState::new(Alignment::Saved);
        state.begin(Operation::Clear);
        state.finish(Operation::Clear, Ok(()));
        state.begin(Operation::Undo);
        state.finish(
            Operation::Undo,
            Err(Failure {
                message: "Nothing to put back".into(),
                unknown: false,
            }),
        );
        assert!(!state.can_undo());
        assert_eq!(state.retry, None);
        assert!(state.error.is_some());
        assert!(state.unsaved, "the zero is still removed");
    }

    #[test]
    fn a_new_zero_ends_the_undo() {
        let mut state = DeviceState::new(Alignment::Saved);
        for operation in [Operation::Clear, Operation::Apply] {
            state.begin(operation);
            state.finish(operation, Ok(()));
        }
        assert!(!state.can_undo());
    }
}
