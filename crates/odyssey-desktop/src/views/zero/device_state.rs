//! One tracker's state in the zero window: the operation in flight, the alignment, and what came of
//! the last operation.
//!
//! The transitions here depend on neither the window nor the device's transport.

use crate::workspace::Alignment;

pub(super) const MAX_SHOT_LOOKBACK_MS: u16 = 1023;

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
    pub(super) const ALL: [Self; 5] = [
        Self::Apply,
        Self::Save,
        Self::Reset,
        Self::Clear,
        Self::Undo,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Apply => "Zeroing…",
            Self::Save => "Saving zero…",
            Self::Reset => "Going back to the saved zero…",
            Self::Clear => "Removing zero…",
            Self::Undo => "Putting the zero back…",
        }
    }

    /// What to say once it is done. `unsaved`: the zero in use now isn't the saved one.
    pub(super) fn done(self, unsaved: bool) -> &'static str {
        match self {
            Self::Apply => {
                "Zeroed, but not saved yet. If the orange cross is on the center, select Save zero. If not, zero again."
            }
            Self::Save => "Zero saved.",
            Self::Reset => "The tracker is back to the zero you last saved.",
            Self::Clear => "Zero removed. Select Save zero to keep it removed, or zero again.",
            Self::Undo if unsaved => "The zero is back, but it isn't saved yet.",
            Self::Undo => "The zero is back.",
        }
    }
}

/// Which shots zero the tracker. The Z key always does. Saving goes back to `None`: the zero is
/// right then, and another shot would replace it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ZeroingShots {
    None,
    /// The next one. When it worked, this goes back to `None`, so that the shots after it can test
    /// the zero without changing it.
    Next,
    Every,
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
    pub(super) pending: Option<Operation>,
    pub(super) alignment: Alignment,
    pub(super) unsaved: bool,
    pub(super) unknown: bool,
    pub(super) error: Option<String>,
    /// The last operation, once it worked.
    pub(super) done: Option<Operation>,
    pub(super) zeroing_shots: ZeroingShots,
    /// The state that a reset or removal replaced, while it can be undone.
    replaced: Option<Replaced>,
    shot_lookback: u16,
    shot_lookback_revision: u64,
}

impl DeviceState {
    pub(super) fn new(alignment: Alignment) -> Self {
        Self {
            pending: None,
            alignment,
            unsaved: alignment == Alignment::Applied,
            unknown: false,
            error: None,
            done: None,
            zeroing_shots: ZeroingShots::None,
            replaced: None,
            shot_lookback: 0,
            shot_lookback_revision: 0,
        }
    }

    pub(super) fn begin(&mut self, operation: Operation) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.pending = Some(operation);
        self.error = None;
        self.done = None;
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
                self.done = Some(operation);
                self.zeroing_shots = match (operation, self.zeroing_shots) {
                    (Operation::Save, _) | (Operation::Apply, ZeroingShots::Next) => {
                        ZeroingShots::None
                    }
                    (_, shots) => shots,
                };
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
                }
            }
        }
    }

    /// Whether there is a zero to save, and it is known to be the one the user checked.
    pub(super) fn can_save(&self) -> bool {
        self.unsaved && !self.unknown && self.pending.is_none()
    }

    /// Whether the last change to the zero can be undone.
    pub(super) fn can_undo(&self) -> bool {
        self.replaced.is_some() && self.pending.is_none()
    }

    /// Whether something here is lost when the app closes.
    pub(super) fn has_unsaved_zero(&self) -> bool {
        self.unsaved || self.unknown || self.pending.is_some()
    }

    pub(super) fn shot_lookback_ms(&self) -> u16 {
        self.shot_lookback
    }

    pub(super) fn set_shot_lookback_ms(&mut self, lookback_ms: u16) {
        self.shot_lookback = lookback_ms;
        self.shot_lookback_revision = self.shot_lookback_revision.wrapping_add(1);
    }

    pub(super) fn shot_lookback_revision(&self) -> u64 {
        self.shot_lookback_revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_apply_never_advances_to_save() {
        let mut state = DeviceState::new(Alignment::NotVerified);
        assert!(state.begin(Operation::Apply));
        state.finish(
            Operation::Apply,
            Err(Failure {
                message: "No valid pose".into(),
                unknown: false,
            }),
        );
        assert_eq!(state.alignment, Alignment::NotVerified);
        assert!(!state.unsaved);
        assert!(state.error.is_some());
    }

    #[test]
    fn next_shot_ends_with_a_zero_that_worked_and_both_end_with_a_save() {
        let failed = |unknown| {
            Err(Failure {
                message: "No valid pose".into(),
                unknown,
            })
        };
        for shots in [ZeroingShots::None, ZeroingShots::Next, ZeroingShots::Every] {
            let mut state = DeviceState::new(Alignment::Saved);
            state.zeroing_shots = shots;
            for (operation, result) in [
                (Operation::Apply, failed(false)),
                (Operation::Apply, failed(true)),
                (Operation::Clear, Ok(())),
                (Operation::Undo, Ok(())),
                (Operation::Save, failed(false)),
                (Operation::Reset, Ok(())),
            ] {
                state.begin(operation);
                state.finish(operation, result);
                assert_eq!(state.zeroing_shots, shots, "after {operation:?}");
            }
            state.begin(Operation::Apply);
            assert_eq!(state.zeroing_shots, shots, "it may still fail");
            state.finish(Operation::Apply, Ok(()));
            let after = match shots {
                ZeroingShots::Every => ZeroingShots::Every,
                ZeroingShots::Next | ZeroingShots::None => ZeroingShots::None,
            };
            assert_eq!(state.zeroing_shots, after);
            state.zeroing_shots = shots;
            state.begin(Operation::Save);
            state.finish(Operation::Save, Ok(()));
            assert_eq!(state.zeroing_shots, ZeroingShots::None);
        }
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
