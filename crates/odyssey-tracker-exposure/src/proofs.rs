//! Plays the caller of [`ExposureControl`] with a tracker that may lose requests and answers, and
//! proves the rules at the top of the crate.

use vstd::prelude::*;

use crate::*;

verus! {

/// What a tracker really has.
pub struct Actual {
    pub preset: ScreenExposurePreset,
    pub auto: bool,
}

impl Memory {
    pub open spec fn explains(self, preset: ScreenExposurePreset) -> bool {
        self.own == Some(preset) || self.replaced_by == Some(preset) || self.unconfirmed == Some(preset)
    }

    /// Whether this is enough to tell the tracker's own exposure from another one that it has. Before
    /// anything is known, the tracker has its own.
    pub open spec fn tells(self, preset: ScreenExposurePreset, own: ScreenExposurePreset) -> bool {
        match self.own {
            Some(known) => known == own && self.explains(preset),
            None => preset == own,
        }
    }
}

/// Whether a tracker that had `before` can have `after` once `answer` came back. A question or its
/// answer can get lost.
pub open spec fn is_honest(
    question: Question,
    answer: Result<Answer, ExposureError>,
    before: Actual,
    after: Actual,
) -> bool {
    let asked_for = match question {
        Question::Use(preset) => Actual { preset, auto: false },
        Question::Auto(auto) => Actual { auto, ..before },
        _ => before,
    };
    match answer {
        Ok(Answer::Done) => after == asked_for,
        Ok(Answer::Settings(preset)) if question is Settings => after == before && preset == before.preset,
        // A tracker without auto exposure has it off.
        Err(ExposureError::Unsupported) => after == before && (question == Question::Auto(false) ==> !before.auto),
        Ok(_) | Err(ExposureError::Unconfirmed) => after == before || after == asked_for,
        Err(_) => after == before,
    }
}

impl ExposureControl {
    pub open(crate) spec fn is_valid(self) -> bool {
        &&& self.memory.own is None ==> self.has is None
        &&& self.has matches Some(has) ==> self.supported == Some(true) && match self.memory.replaced_by {
            Some(other) => other == has.preset,
            None => self.memory.own == Some(has.preset),
        }
        &&& self.change is Some ==> self.failed is None && self.refused is None
    }

    /// Whether everything that Odyssey believes about the tracker is true.
    pub open(crate) spec fn knows(self, actual: Actual, own: ScreenExposurePreset) -> bool {
        &&& self.memory.tells(actual.preset, own)
        &&& self.has matches Some(has) ==> has.preset == actual.preset
        &&& self.auto matches Some(auto) ==> auto == actual.auto
    }

    pub open(crate) spec fn is_idle(self) -> bool {
        self.asked is None
    }

    pub open(crate) spec fn is_replaced(self) -> bool {
        self.has is Some && self.memory.replaced_by is Some
    }

    pub open(crate) spec fn takes_exposures(self) -> bool {
        self.supported == Some(true) || (self.supported is None && self.supported_before == Some(true))
    }

    pub open(crate) spec fn shown_error(self) -> Option<ExposureError> {
        match self.failed {
            Some(failed) if self.takes_exposures() => Some(failed.error),
            _ => None,
        }
    }

    pub open(crate) spec fn has_only(self, memory: Memory) -> bool {
        self.memory == memory && self.remembered == memory && self.change is None && self.failed is None
            && self.refused is None && self.has is None && self.auto is None
    }

    pub open(crate) spec fn same_memory(self, before: Self) -> bool {
        self.memory == before.memory && self.remembered == before.remembered
    }

    pub open(crate) spec fn has_remembered(self, memory: Memory) -> bool {
        self.memory == memory && self.remembered == memory
    }

    pub open(crate) spec fn last_memory(self) -> Memory {
        self.memory
    }

    pub open(crate) spec fn last_remembered(self) -> Memory {
        self.remembered
    }

    pub open(crate) spec fn change_asked_for(self) -> Option<Change> {
        self.change
    }

    pub open(crate) spec fn refusal(self) -> Option<ExposureError> {
        self.refused
    }

    pub open(crate) spec fn group_preset(self) -> Option<ScreenExposurePreset> {
        self.group
    }

    pub open(crate) spec fn known_own(self) -> Option<ScreenExposurePreset> {
        self.memory.own
    }

    pub open(crate) spec fn knows_settings(self) -> bool {
        self.has is Some || self.supported == Some(false)
    }

    pub open(crate) spec fn question(self) -> Option<Question> {
        self.asked
    }

    pub open(crate) spec fn with_group(self, group: Option<ScreenExposurePreset>) -> Self {
        Self { group, ..self }
    }

    pub open(crate) spec fn with_change(self, change: Option<Change>) -> Self {
        Self { change, ..self }
    }

    pub open(crate) spec fn without_failure(self) -> Self {
        Self { failed: None, ..self }
    }

    pub open(crate) spec fn retrying_at(self, now: Time) -> Self {
        match self.failed {
            Some(failed) => Self { failed: Some(Failed { retry_at: Some(now), ..failed }), ..self },
            None => self,
        }
    }

    pub open(crate) spec fn without_refusal(self) -> Self {
        Self { refused: None, ..self }
    }

    pub open(crate) spec fn shown_result(self) -> Option<ExposureError> {
        if self.refused is Some { self.refused } else { self.shown_error() }
    }

    // What the tracker should have, and what is left to do.

    pub(crate) open spec fn wants_own(self, mode: ExposureMode) -> Goal {
        Goal {
            preset: self.memory.own,
            replaces: false,
            auto: mode is Auto,
            renew: mode is Fixed,
        }
    }

    pub(crate) open spec fn wants(self) -> Goal {
        let mode = match self.change {
            Some(Change::Mode(mode)) => mode,
            _ => self.memory.mode,
        };
        match self.change {
            Some(Change::Own(preset)) => Goal { preset: Some(preset), ..self.wants_own(ExposureMode::Fixed) },
            Some(Change::Lend) => self.wants_own(mode),
            _ if self.group is Some && mode is Group => Goal {
                preset: self.group,
                replaces: true,
                auto: false,
                renew: true,
            },
            _ => self.wants_own(mode),
        }
    }

    pub(crate) open spec fn lacks_for(self, goal: Goal) -> Option<Question> {
        let auto = if self.auto == Some(goal.auto) { None } else { Some(Question::Auto(goal.auto)) };
        match (self.supported, self.has) {
            (None, _) => Some(Question::Support),
            (Some(true), None) => Some(Question::Settings),
            (Some(true), Some(has)) => match goal.preset {
                Some(preset) if has.preset != preset || (goal.renew && has.renewed == false) => Some(Question::Use(preset)),
                _ => auto,
            },
            (Some(false), _) => if self.memory.mode is Group && (self.change is None || self.change == Some(Change::Lend)) {
                None
            } else {
                auto
            },
        }
    }

    pub open(crate) spec fn lacks(self) -> Option<Question> {
        self.lacks_for(self.wants())
    }

    pub open(crate) spec fn asks(self, question: Question) -> bool {
        &&& self.lacks() == Some(question)
        &&& question matches Question::Use(preset) ==> self.memory.unconfirmed == Some(preset)
    }

    pub(crate) open spec fn waits_for(self, goal: Goal, now: Time) -> bool {
        self.failed matches Some(failed) && failed.goal == goal
            && (failed.retry_at matches Some(retry_at) ==> now.millis < retry_at.millis)
    }

    pub open(crate) spec fn is_waiting(self, now: Time) -> bool {
        self.waits_for(self.wants(), now)
    }

    /// Nothing is left to do, or it has to wait.
    pub open(crate) spec fn is_at_rest(self, now: Time) -> bool {
        self.is_waiting(now) || (self.lacks() is None && self.failed is None
            && (self.change is None || self.change == Some(Change::Lend)))
    }

    pub open(crate) spec fn has_reached(self, before: Self) -> bool {
        let goal = before.wants();
        &&& self == (Self {
            memory: Memory {
                mode: match before.change {
                    Some(Change::Own(_)) => ExposureMode::Fixed,
                    Some(Change::Mode(mode)) => mode,
                    _ => before.memory.mode,
                },
                own: match before.change {
                    Some(Change::Own(preset)) => Some(preset),
                    _ => before.memory.own,
                },
                replaced_by: match before.has {
                    Some(has) => if goal.replaces { Some(has.preset) } else { None },
                    None => before.memory.replaced_by,
                },
                ..before.memory
            },
            has: match before.has {
                Some(has) => Some(Has { renewed: true, ..has }),
                None => None,
            },
            change: if before.change == Some(Change::Lend) { before.change } else { None },
            failed: None,
            ..before
        })
    }

    /// Whether what is remembered stays the same until the tracker answers, apart from what is sent
    /// next.
    pub open(crate) spec fn has_no_news(self, now: Time) -> bool {
        &&& self.change == Some(Change::Mode(ExposureMode::Group)) ==> !self.knows_settings()
        &&& self.lacks() is None && !self.is_waiting(now) ==> {
            &&& self.change is None || self.change == Some(Change::Lend)
            &&& self.has matches Some(has) ==> self.memory.replaced_by == (if self.wants().replaces { Some(has.preset) } else { None })
        }
    }

    /// Whether the next step has nothing to remember.
    pub open(crate) spec fn is_quiet(self, now: Time) -> bool {
        &&& self.memory == self.remembered
        &&& self.has_no_news(now)
        &&& self.lacks() matches Some(Question::Use(preset)) ==> self.is_waiting(now) || self.memory.unconfirmed == Some(preset)
    }

    /// How much is left to do at most, apart from remembering it. A change that fails is over, a goal
    /// that fails has to wait, and every answer brings the tracker closer to its goal.
    pub open(crate) spec fn left_unsaved(self, now: Time) -> int {
        let change = if self.change is Some { 40int } else { 0 };
        let open = if self.is_waiting(now) { 0int } else { 20 };
        let goal = match self.lacks() {
            Some(Question::Support) => 8int,
            Some(Question::Settings) => 6,
            Some(Question::Use(_)) => 4,
            Some(Question::Auto(_)) => 2,
            None => 0,
        };
        change + open + goal
    }

    pub open(crate) spec fn left(self, now: Time) -> int {
        self.left_unsaved(now) + if self.is_quiet(now) { 0int } else { 1 }
    }

    // What becomes of a change.

    pub open(crate) spec fn has_everything(self) -> bool {
        self.lacks() is None && self.failed is None
    }

    pub open(crate) spec fn is_changed(self, change: Change) -> bool {
        match change {
            Change::Own(preset) => self.memory.own == Some(preset) && self.memory.mode is Fixed
                && self.supported == Some(true) && self.has_everything(),
            Change::Mode(mode) => self.memory.mode == mode && (mode is Group || self.has_everything()),
            Change::Lend => false,
        }
    }

    /// What can have become of the change in `before`: it goes on, it was refused, or it is done.
    pub open(crate) spec fn went_on(self, before: Self) -> bool {
        &&& self.group == before.group
        &&& self.supported_before == before.supported_before
        &&& before.supported is Some ==> self.supported == before.supported
        &&& before.memory.own is Some ==> self.memory.own is Some
        &&& match before.change {
            None => self.change is None && self.refused == before.refused && self.memory.mode == before.memory.mode
                && (before.has_everything() ==> self.has_everything()),
            Some(change) => {
                ||| self.change == before.change && self.refused == before.refused && self.memory.mode == before.memory.mode
                ||| self.change is None && self.refused is Some && self.memory.mode == before.memory.mode
                ||| self.change is None && self.refused == before.refused && self.is_changed(change)
            },
        }
    }

    /// The tracker's own exposure after steps from here to `after`. Only a change that someone asked
    /// for gives it another one.
    pub open(crate) spec fn own_after(self, after: Self, own: ScreenExposurePreset) -> ScreenExposurePreset {
        match self.change {
            Some(Change::Own(preset)) if after.change is None && after.refused is None => preset,
            _ => own,
        }
    }
}


/// A tracker on a link that loses requests and answers.
pub trait Tracker {
    spec fn actual(&self) -> Actual;

    /// Asks `question` and waits for the answer. Odyssey can end before the tracker does what it is
    /// asked, or after that, and `file` has to be enough then.
    fn ask(
        &mut self,
        question: Question,
        Ghost(file): Ghost<Memory>,
        Ghost(own): Ghost<ScreenExposurePreset>,
    ) -> (answer: Result<Answer, ExposureError>)
        requires
            file.tells(old(self).actual().preset, own),
            question matches Question::Use(preset) ==> file.tells(preset, own),
        ensures
            is_honest(question, answer, old(self).actual(), final(self).actual()),
    ;
}

/// Takes every step that the tracker needs, as the hub does. It always ends.
pub fn settle<T: Tracker>(
    control: &mut ExposureControl,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (own_after: Ghost<ScreenExposurePreset>)
    requires
        old(control).is_valid(),
        old(control).is_idle(),
        old(control).knows(old(tracker).actual(), own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        final(control).is_valid(),
        final(control).is_idle(),
        final(control).is_at_rest(now),
        final(control).went_on(*old(control)),
        final(control).knows(final(tracker).actual(), own_after@),
        final(control).last_remembered().tells(final(tracker).actual().preset, own_after@),
        own_after@ == old(control).own_after(*final(control), own),
{
    let ghost start = *control;
    let ghost mut own_now = own;
    loop
        invariant
            start == *old(control),
            control.is_valid(),
            control.is_idle(),
            control.went_on(start),
            control.knows(tracker.actual(), own_now),
            own_now == start.own_after(*control, own),
            now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
        decreases control.left(now),
    {
        let ghost before = *control;
        let step = control.next_step(now);
        proof {
            own_now = before.own_after(*control, own_now);
        }
        match step {
            None => return Ghost(own_now),
            Some(Step::Remember(_)) => {}
            Some(Step::Ask(question)) => {
                let answer = tracker.ask(question, Ghost(control.last_remembered()), Ghost(own_now));
                control.answered(now, answer);
            }
        }
    }
}


/// Whether the tracker has the exposure of its group, or its own if there is none or if `mode` says
/// so.
pub open spec fn is_right(
    actual: Actual,
    mode: ExposureMode,
    group: Option<ScreenExposurePreset>,
    own: ScreenExposurePreset,
) -> bool {
    actual.auto == (mode is Auto) && actual.preset == match group {
        Some(preset) if mode is Group => preset,
        _ => own,
    }
}

/// Odyssey ended at any moment and starts again with what it had remembered.
pub fn start_again<T: Tracker>(
    file: Memory,
    group: Option<ScreenExposurePreset>,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (control: ExposureControl)
    requires
        file.tells(old(tracker).actual().preset, own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        control.is_valid(),
        control.knows(final(tracker).actual(), own),
        control.last_remembered().tells(final(tracker).actual().preset, own),
{
    let mut control = ExposureControl::new(file);
    control.set_group(group);
    let _ = settle(&mut control, tracker, now, Ghost(own));
    control
}

/// The tracker's group gets another exposure, or the tracker another group.
pub fn follow_group<T: Tracker>(
    control: &mut ExposureControl,
    group: Option<ScreenExposurePreset>,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (error: Option<ExposureError>)
    requires
        old(control).is_valid(),
        old(control).is_idle(),
        old(control).change_asked_for() is None,
        old(control).knows(old(tracker).actual(), own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        final(control).is_valid(),
        final(control).knows(final(tracker).actual(), own),
        final(control).last_memory().mode == old(control).last_memory().mode,
        error is None && final(control).takes_exposures()
            ==> is_right(final(tracker).actual(), final(control).last_memory().mode, group, own),
{
    control.set_group(group);
    control.retry();
    let _ = settle(control, tracker, now, Ghost(own));
    control.error()
}

/// Someone gives the tracker another exposure of its own.
pub fn set_own<T: Tracker>(
    control: &mut ExposureControl,
    preset: ScreenExposurePreset,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (result: Result<(), ExposureError>)
    requires
        old(control).is_valid(),
        old(control).is_idle(),
        old(control).refusal() is None,
        old(control).knows(old(tracker).actual(), own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        final(control).is_valid(),
        final(control).change_asked_for() is None,
        match result {
            Ok(()) => {
                &&& final(control).knows(final(tracker).actual(), preset)
                &&& final(control).last_memory().mode is Fixed
                &&& is_right(final(tracker).actual(), ExposureMode::Fixed, None, preset)
            },
            Err(_) => {
                &&& final(control).knows(final(tracker).actual(), own)
                &&& final(control).last_memory().mode == old(control).last_memory().mode
            },
        },
{
    control.change(Change::Own(preset));
    let _ = settle(control, tracker, now, Ghost(own));
    control.result()
}

/// Someone chooses where the tracker takes its exposure from.
pub fn set_mode<T: Tracker>(
    control: &mut ExposureControl,
    mode: ExposureMode,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (result: Result<(), ExposureError>)
    requires
        old(control).is_valid(),
        old(control).is_idle(),
        old(control).refusal() is None,
        old(control).knows(old(tracker).actual(), own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        final(control).is_valid(),
        final(control).change_asked_for() is None,
        final(control).knows(final(tracker).actual(), own),
        match result {
            Ok(()) => {
                &&& final(control).last_memory().mode == mode
                &&& final(control).takes_exposures()
                    ==> is_right(final(tracker).actual(), mode, final(control).group_preset(), own)
            },
            // The group's counts even if the tracker can't have it yet.
            Err(_) => final(control).last_memory().mode == old(control).last_memory().mode
                || final(control).last_memory().mode == mode && mode is Group,
        },
{
    control.change(Change::Mode(mode));
    let _ = settle(control, tracker, now, Ghost(own));
    control.result()
}

/// The tracker is about to save its settings, and only does so after `Ok`.
pub fn prepare_saving<T: Tracker>(
    control: &mut ExposureControl,
    tracker: &mut T,
    now: Time,
    Ghost(own): Ghost<ScreenExposurePreset>,
) -> (result: Result<(), ExposureError>)
    requires
        old(control).is_valid(),
        old(control).is_idle(),
        old(control).refusal() is None,
        old(control).knows(old(tracker).actual(), own),
        now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
    ensures
        final(control).is_valid(),
        final(control).knows(final(tracker).actual(), own),
        result is Ok && final(control).takes_exposures() ==> final(tracker).actual().preset == own,
{
    control.change(Change::Lend);
    let _ = settle(control, tracker, now, Ghost(own));
    control.result()
}

}
