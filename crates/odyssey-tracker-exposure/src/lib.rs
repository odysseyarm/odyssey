//! Decides which exposure and gain a tracker should have, and how it gets them.
//!
//! [`ExposureControl`] has no links, tasks or clock. The caller tells it what changed, takes each
//! [`next_step`](ExposureControl::next_step), and passes on what the tracker
//! [`answered`](ExposureControl::answered).
//!
//! A tracker holds one exposure and gain at a time, so its own have to survive a group's. Answers
//! can get lost, and then only the tracker knows what it has. It is asked before anything else is
//! sent.
//!
//! Verus proves these rules, whatever gets lost and in whatever order things happen:
//!
//! - The tracker's own exposure is never lost, and never mistaken for a group's. That stays true if
//!   Odyssey ends at any moment and only has what it remembered.
//! - An exposure is remembered before it is sent.
//! - A change is done or refused. If it is done, the tracker has it. If it is refused, the exposure
//!   that someone chose before still counts.
//! - A tracker that may save its settings has its own exposure.
//! - The steps come to an end, even if nothing gets through.
//! - A tracker gets an exposure only if it takes one.
//!
//! `proofs.rs` plays the caller and states the rules. Run the proof with `tools/verify-verus.sh` and
//! the pinned verifier on `PATH`. The gate rejects unproved assumptions.

#![cfg_attr(verus_only, feature(proc_macro_hygiene))]

use core::fmt;

#[cfg(verus_only)]
use proofs::{Actual, is_honest};
#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg(verus_only)]
mod proofs;

/// An exposure and gain that a tracker uses together.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ScreenExposurePreset {
    pub exposure_us: u16,
    pub gain: u8,
}

/// Where a tracker takes its exposure and gain from. Every mode keeps the active group, so the
/// tracked screens do not change.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum ExposureMode {
    /// The active group's saved exposure and gain.
    #[default]
    Group,
    /// The firmware's auto exposure.
    Auto,
    /// The tracker's own exposure and gain, whichever group it follows.
    Fixed,
}

/// Pause before an exposure that didn't get through is sent again. Sending one stops the tracker's
/// reports for a moment.
#[cfg_attr(verus_only, verus_verify)]
pub const RETRY_DELAY_MILLIS: u64 = 2_000;

/// A moment on the caller's clock, which can start at any time.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Time {
    pub millis: u64,
}

/// Why the tracker doesn't have an exposure that it should.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExposureError {
    OutOfRange,
    TooLong,
    Unsupported,
    Busy,
    /// It may have taken it all the same.
    Unconfirmed,
    NoLink,
}

#[cfg_attr(verus_only, verifier::external)]
impl fmt::Display for ExposureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutOfRange => {
                "Use an exposure from 100 to 12,700 µs in steps of 100 µs, and a gain from 1 to 8."
            }
            Self::TooLong => {
                "This exposure is too long for the tracker's frame rate. Shorten it and try again."
            }
            Self::Unsupported => {
                "This needs newer tracker firmware. Update the tracker and try again."
            }
            Self::Busy => "The tracker is busy. Close the camera preview and try again.",
            Self::Unconfirmed => {
                "The tracker didn't confirm the exposure change. Check the connection and try again."
            }
            Self::NoLink => "Reconnect the tracker before changing its exposure.",
        })
    }
}

#[cfg_attr(verus_only, verifier::external)]
impl core::error::Error for ExposureError {}

#[cfg_attr(verus_only, verus_verify)]
impl ExposureError {
    /// Whether another try ends the same until the exposure or the tracker's settings change.
    #[cfg_attr(verus_only, verus_spec(result => ensures result == (self is OutOfRange || self is TooLong || self is Unsupported)))]
    const fn is_final(self) -> bool {
        matches!(self, Self::OutOfRange | Self::TooLong | Self::Unsupported)
    }
}

/// What Odyssey remembers about a tracker's exposure, also while the tracker is away.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    pub mode: ExposureMode,
    /// The tracker's own.
    pub own: Option<ScreenExposurePreset>,
    /// What the tracker has in place of its own.
    pub replaced_by: Option<ScreenExposurePreset>,
    /// What was sent and not confirmed. The tracker may have it.
    pub unconfirmed: Option<ScreenExposurePreset>,
}

/// What the caller has to do next.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Save this before anything else happens. It needs no answer.
    Remember(Memory),
    Ask(Question),
}

/// What to ask the tracker. Each question needs an [`Answer`] or an error.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// Whether it takes an exposure and gain as one setting.
    Support,
    /// Which exposure and gain are in its settings.
    Settings,
    /// To use this exposure and gain, without auto exposure.
    Use(ScreenExposurePreset),
    /// To turn auto exposure on or off.
    Auto(bool),
}

#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Supported(bool),
    Settings(ScreenExposurePreset),
    Done,
}

/// A change that someone waits for. The tracker goes back to what it had if it fails.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Mode(ExposureMode),
    /// Gives the tracker another exposure of its own.
    Own(ScreenExposurePreset),
    /// Has the tracker on its own exposure until [`ExposureControl::end_change`], so that it can
    /// save its settings.
    Lend,
}

/// What the tracker should have.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Goal {
    /// `None` before anything is known about the tracker's own.
    preset: Option<ScreenExposurePreset>,
    /// Whether `preset` takes the place of the tracker's own.
    replaces: bool,
    auto: bool,
    /// Whether to send `preset` even if a tracker that just connected says that it has it. Earlier
    /// firmware can have frame subtraction on until then.
    renew: bool,
}

/// The exposure and gain in the tracker's settings.
#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Has {
    preset: ScreenExposurePreset,
    /// False until it was sent on this link, or until that turned out not to be needed.
    renewed: bool,
}

#[cfg_attr(verus_only, verus_verify, derive(Structural))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Failed {
    error: ExposureError,
    /// Another goal is tried at once.
    goal: Goal,
    /// `None` until something changes, because the tracker would refuse it again.
    retry_at: Option<Time>,
}

#[cfg_attr(verus_only, verus_verify)]
#[derive(Debug)]
pub struct ExposureControl {
    memory: Memory,
    /// `memory` as the caller last got it.
    remembered: Memory,
    /// The exposure of the tracker's group.
    group: Option<ScreenExposurePreset>,
    /// Whether the tracker takes an exposure and gain. `None` until it says so on this link.
    supported: Option<bool>,
    /// What it said about that on an earlier link.
    supported_before: Option<bool>,
    /// Whether what the tracker says it has is its own exposure, unless Odyssey put it there. A
    /// tracker that connects while it follows its group can have been set elsewhere. Otherwise,
    /// what someone chose here counts.
    trusted: bool,
    /// `None` while only the tracker knows.
    has: Option<Has>,
    /// Whether auto exposure is on. `None` while only the tracker knows.
    auto: Option<bool>,
    asked: Option<Question>,
    change: Option<Change>,
    /// Why the last change didn't happen.
    refused: Option<ExposureError>,
    failed: Option<Failed>,
}
#[cfg_attr(verus_only, verus_verify)]
impl ExposureControl {
    #[cfg_attr(verus_only, verus_spec(this =>
        ensures
            this.is_valid(),
            this.is_idle(),
            this.has_only(memory),
            forall|actual: Actual, own: ScreenExposurePreset| memory.tells(actual.preset, own)
                ==> #[trigger] this.knows(actual, own),
    ))]
    #[must_use]
    pub fn new(memory: Memory) -> Self {
        Self {
            memory,
            remembered: memory,
            group: None,
            supported: None,
            supported_before: None,
            trusted: memory.mode == ExposureMode::Group,
            has: None,
            auto: None,
            asked: None,
            change: None,
            refused: None,
            failed: None,
        }
    }

    /// Reports come over a new link. The tracker may have been restarted or set elsewhere.
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(),
        ensures
            final(self).is_valid(),
            final(self).is_idle(),
            final(self).same_memory(*old(self)),
            forall|actual: Actual, own: ScreenExposurePreset| #[trigger] old(self).knows(actual, own)
                ==> final(self).knows(actual, own),
    ))]
    pub fn connected(&mut self) {
        *self = Self {
            remembered: self.remembered,
            group: self.group,
            supported_before: self.last_said(),
            ..Self::new(self.memory)
        };
    }

    /// The tracker's group has this exposure now.
    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == old(self).with_group(preset),
    ))]
    pub const fn set_group(&mut self, preset: Option<ScreenExposurePreset>) {
        self.group = preset;
    }

    /// Someone asks for `change`. [`Self::result`] tells how it went once there are no more steps.
    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == old(self).without_failure().with_change(Some(change)),
    ))]
    pub const fn change(&mut self, change: Change) {
        self.retry();
        self.change = Some(change);
    }

    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == old(self).with_change(None),
    ))]
    pub const fn end_change(&mut self) {
        self.change = None;
    }

    /// Someone asks for the exposure that the tracker should have, so there is no more waiting.
    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == old(self).without_failure(),
    ))]
    pub const fn retry(&mut self) {
        self.failed = None;
    }

    /// The tracker may take what it refused before, now that its settings changed.
    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == old(self).retrying_at(now),
    ))]
    pub const fn settings_changed(&mut self, now: Time) {
        if let Some(failed) = &mut self.failed {
            failed.retry_at = Some(now);
        }
    }

    /// Changes the exposure and gain kept for the tracker. While others are in use, it takes effect
    /// when the tracker leaves them.
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(), old(self).is_replaced(),
        ensures
            final(self).is_valid(),
            final(self).is_idle() == old(self).is_idle(),
            forall|actual: Actual, before: ScreenExposurePreset| #[trigger] old(self).knows(actual, before)
                ==> final(self).knows(actual, own),
    ))]
    pub const fn keep_own(&mut self, own: ScreenExposurePreset) {
        self.memory.own = Some(own);
    }

    /// Someone wrote the tracker's own exposure into its registers. `confirmed` is false if nobody
    /// knows whether it took it.
    ///
    /// Call this only while no other exposure replaces the tracker's own.
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(), !old(self).is_replaced(), old(self).known_own() is Some,
        ensures
            final(self).is_valid(),
            final(self).is_idle() == old(self).is_idle(),
            confirmed ==> forall|actual: Actual, before: ScreenExposurePreset| #[trigger] old(self).knows(actual, before)
                ==> final(self).knows(Actual { preset: own, ..actual }, own),
            !confirmed ==> forall|actual: Actual, before: ScreenExposurePreset| #[trigger] old(self).knows(actual, before) && actual.preset == before
                ==> final(self).knows(actual, before) && final(self).knows(Actual { preset: own, ..actual }, before),
    ))]
    pub fn wrote_own(&mut self, own: ScreenExposurePreset, confirmed: bool) {
        if confirmed {
            self.memory.own = Some(own);
            if let Some(has) = &mut self.has {
                has.preset = own;
            }
        } else {
            self.memory.unconfirmed = Some(own);
            self.has = None;
        }
    }

    /// What to do at `now`. Ask again after each step until there is none.
    #[cfg_attr(verus_only, verus_spec(step =>
        requires old(self).is_valid(), old(self).is_idle(),
        ensures
            final(self).is_valid(),
            final(self).has_remembered(final(self).last_memory()),
            final(self).went_on(*old(self)),
            final(self).left(now) <= old(self).left(now),
            forall|actual: Actual, own: ScreenExposurePreset| #[trigger] old(self).knows(actual, own)
                ==> final(self).knows(actual, old(self).own_after(*final(self), own)),
            match step {
                Some(Step::Remember(memory)) => final(self).has_remembered(memory) && final(self).is_idle()
                    && final(self).left(now) < old(self).left(now),
                Some(Step::Ask(question)) => final(self).question() == Some(question) && final(self).asks(question)
                    && !final(self).is_waiting(now)
                    && (question is Settings || question is Use ==> final(self).takes_exposures()),
                None => final(self).is_idle() && final(self).is_at_rest(now),
            },
    ))]
    pub fn next_step(&mut self, now: Time) -> Option<Step> {
        let question = self.next_question(now);
        if let Some(Question::Use(preset)) = question {
            // Its answer can get lost.
            self.memory.unconfirmed = Some(preset);
        }
        if self.memory != self.remembered {
            self.remembered = self.memory;
            return Some(Step::Remember(self.memory));
        }
        self.asked = question;
        Some(Step::Ask(question?))
    }

    #[cfg_attr(verus_only, verus_spec(question =>
        requires old(self).is_valid(), old(self).asked is None,
        ensures
            final(self).is_valid(),
            final(self).asked is None,
            final(self).remembered == old(self).remembered,
            final(self).went_on(*old(self)),
            final(self).left_unsaved(now) <= old(self).left_unsaved(now),
            old(self).is_quiet(now) ==> final(self).memory == old(self).memory,
            final(self).has_no_news(now),
            forall|actual: Actual, own: ScreenExposurePreset| #[trigger] old(self).knows(actual, own)
                ==> final(self).knows(actual, old(self).own_after(*final(self), own)),
            question is Some ==> question == final(self).lacks() && !final(self).is_waiting(now),
            question is None ==> final(self).is_at_rest(now),
    ))]
    fn next_question(&mut self, now: Time) -> Option<Question> {
        if self.supported == Some(false) && matches!(self.change, Some(Change::Own(_))) {
            self.change = None;
            self.refused = Some(ExposureError::Unsupported);
        }
        if self.change == Some(Change::Mode(ExposureMode::Group)) && self.is_known() {
            // This one stays even if the group's exposure can't be used.
            self.change = None;
            self.memory.mode = ExposureMode::Group;
        }
        let goal = self.goal();
        if self.waits(goal, now) {
            return None;
        }
        let question = self.missing(goal);
        if question.is_none() {
            self.reached(goal);
        }
        question
    }

    /// Whether `goal` failed and it isn't time for another try.
    #[cfg_attr(verus_only, verus_spec(result => ensures result == self.waits_for(goal, now)))]
    fn waits(&self, goal: Goal, now: Time) -> bool {
        let Some(failed) = self.failed else {
            return false;
        };
        let too_early = match failed.retry_at {
            Some(retry_at) => now.millis < retry_at.millis,
            None => true,
        };
        failed.goal == goal && too_early
    }

    /// What to ask the tracker next to reach `goal`.
    #[cfg_attr(verus_only, verus_spec(question => ensures question == self.lacks_for(goal)))]
    fn missing(&self, goal: Goal) -> Option<Question> {
        let Some(supported) = self.supported else {
            return Some(Question::Support);
        };
        if supported {
            let Some(has) = self.has else {
                return Some(Question::Settings);
            };
            match goal.preset {
                Some(preset) if has.preset != preset || (goal.renew && !has.renewed) => {
                    return Some(Question::Use(preset));
                }
                _ => {}
            }
        } else if self.memory.mode == ExposureMode::Group
            && matches!(self.change, None | Some(Change::Lend))
        {
            // Such a tracker is left as it is.
            return None;
        }
        if self.auto == Some(goal.auto) {
            return None;
        }
        Some(Question::Auto(goal.auto))
    }

    #[cfg_attr(verus_only, verus_spec(goal => ensures goal == self.wants()))]
    fn goal(&self) -> Goal {
        let mode = match self.change {
            Some(Change::Own(preset)) => {
                return Goal {
                    preset: Some(preset),
                    ..self.own_goal(ExposureMode::Fixed)
                };
            }
            Some(Change::Lend) => return self.own_goal(self.memory.mode),
            Some(Change::Mode(mode)) => mode,
            None => self.memory.mode,
        };
        if self.group.is_some() && mode == ExposureMode::Group {
            Goal {
                preset: self.group,
                replaces: true,
                auto: false,
                renew: true,
            }
        } else {
            self.own_goal(mode)
        }
    }

    /// To have the tracker's own exposure in `mode`.
    #[cfg_attr(verus_only, verus_spec(goal => ensures goal == self.wants_own(mode)))]
    fn own_goal(&self, mode: ExposureMode) -> Goal {
        Goal {
            preset: self.memory.own,
            replaces: false,
            auto: mode == ExposureMode::Auto,
            renew: mode == ExposureMode::Fixed,
        }
    }

    /// The tracker has everything as it should.
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(), goal == old(self).wants(), old(self).lacks() is None,
        ensures final(self).has_reached(*old(self)),
    ))]
    fn reached(&mut self, goal: Goal) {
        self.failed = None;
        if let Some(has) = &mut self.has {
            has.renewed = true;
            self.memory.replaced_by = None;
            if goal.replaces {
                self.memory.replaced_by = Some(has.preset);
            }
        }
        match self.change {
            Some(Change::Own(preset)) => {
                self.memory.mode = ExposureMode::Fixed;
                self.memory.own = Some(preset);
                self.change = None;
            }
            Some(Change::Mode(mode)) => {
                self.memory.mode = mode;
                self.change = None;
            }
            Some(Change::Lend) | None => {}
        }
    }

    /// Takes in what came back for the last [`Step::Ask`].
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(), now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
            old(self).question() matches Some(question) ==> old(self).asks(question) && !old(self).is_waiting(now),
        ensures
            final(self).is_valid(),
            final(self).is_idle(),
            final(self).went_on(*old(self)),
            old(self).question() is Some ==> final(self).left(now) < old(self).left(now),
            forall|before: Actual, after: Actual, own: ScreenExposurePreset|
                #[trigger] old(self).knows(before, own) && old(self).question() is Some
                    && #[trigger] is_honest(old(self).question().unwrap(), answer, before, after)
                ==> final(self).knows(after, own),
    ))]
    pub fn answered(&mut self, now: Time, answer: Result<Answer, ExposureError>) {
        let Some(asked) = self.asked.take() else {
            return;
        };
        match (asked, answer) {
            (Question::Support, Ok(Answer::Supported(supported))) => {
                self.supported = Some(supported);
            }
            (Question::Settings, Ok(Answer::Settings(preset))) => self.reported(preset),
            (Question::Use(preset), Ok(Answer::Done)) => {
                self.tracker_has(preset, true);
                self.auto = Some(false);
            }
            (Question::Auto(auto), Ok(Answer::Done)) => self.auto = Some(auto),
            (_, Err(error)) => self.failed(now, asked, error),
            // The caller never mixes them up.
            (_, Ok(_)) => self.failed(now, asked, ExposureError::Unconfirmed),
        }
    }

    /// Takes in what the tracker has. It says nothing about the tracker's own if Odyssey put it
    /// there.
    #[cfg_attr(verus_only, verus_spec(
        requires old(self).is_valid(),
        ensures
            final(self).has == Some(Has { preset, renewed: false }),
            final(self).memory.own is Some,
            old(self).memory.own is Some && old(self).memory.explains(preset) ==> final(self).memory.own == old(self).memory.own,
            old(self).memory.own is None ==> final(self).memory.own == Some(preset),
            final(self).memory.unconfirmed is None,
            final(self).memory.replaced_by == (if final(self).memory.own == Some(preset) { None } else { Some(preset) }),
            *final(self) == (ExposureControl {
                memory: Memory { mode: old(self).memory.mode, ..final(self).memory },
                has: final(self).has,
                ..*old(self)
            }),
    ))]
    fn reported(&mut self, preset: ScreenExposurePreset) {
        let memory = &mut self.memory;
        let from_odyssey = memory.replaced_by == Some(preset) || memory.unconfirmed == Some(preset);
        if memory.own.is_none() || (self.trusted && !from_odyssey) {
            memory.own = Some(preset);
        }
        self.tracker_has(preset, false);
    }

    /// The tracker has `preset` now, in place of its own if that is another one. What is remembered
    /// says so from then on, whatever happens next.
    #[cfg_attr(verus_only, verus_spec(
        ensures *final(self) == (ExposureControl {
            memory: Memory {
                replaced_by: if old(self).memory.own == Some(preset) { None } else { Some(preset) },
                unconfirmed: None,
                ..old(self).memory
            },
            has: Some(Has { preset, renewed }),
            ..*old(self)
        }),
    ))]
    fn tracker_has(&mut self, preset: ScreenExposurePreset, renewed: bool) {
        self.memory.replaced_by = if self.memory.own == Some(preset) {
            None
        } else {
            Some(preset)
        };
        self.memory.unconfirmed = None;
        self.has = Some(Has { preset, renewed });
    }

    #[cfg_attr(verus_only, verus_spec(
        requires
            old(self).is_valid(),
            now.millis + RETRY_DELAY_MILLIS <= u64::MAX,
            old(self).asked is None,
            old(self).asks(asked),
            !old(self).is_waiting(now),
        ensures
            final(self).is_valid(),
            final(self).asked is None,
            final(self).went_on(*old(self)),
            final(self).left(now) < old(self).left(now),
            final(self).memory == (Memory {
                unconfirmed: if asked is Use && !(error is Unconfirmed) { None } else { old(self).memory.unconfirmed },
                ..old(self).memory
            }),
            final(self).has == (if asked is Use && error is Unconfirmed { None } else { old(self).has }),
            final(self).auto == match asked {
                Question::Use(_) if error is Unconfirmed => None,
                Question::Auto(_) if error is Unconfirmed => None,
                Question::Auto(false) if error is Unsupported => Some(false),
                _ => old(self).auto,
            },
    ))]
    fn failed(&mut self, now: Time, asked: Question, error: ExposureError) {
        let unsure = error == ExposureError::Unconfirmed;
        match asked {
            Question::Support if self.supported_before.is_some() => {
                self.supported = self.supported_before;
                return;
            }
            Question::Auto(false) if error == ExposureError::Unsupported => {
                self.auto = Some(false);
                return;
            }
            Question::Use(_) if unsure => {
                self.has = None;
                self.auto = None;
            }
            // It still has what it had.
            Question::Use(_) => self.memory.unconfirmed = None,
            Question::Auto(_) if unsure => self.auto = None,
            Question::Support | Question::Settings | Question::Auto(_) => {}
        }
        if self.change.take().is_some() {
            self.refused = Some(error);
            if !unsure {
                // The next steps bring the tracker back.
                return;
            }
        }
        let retry_at = if error.is_final() {
            None
        } else {
            Some(Time {
                millis: now.millis + RETRY_DELAY_MILLIS,
            })
        };
        self.failed = Some(Failed {
            error,
            goal: self.goal(),
            retry_at,
        });
    }

    /// When to ask for [`next_step`](Self::next_step) again if nothing changes before.
    #[must_use]
    pub fn deadline(&self) -> Option<Time> {
        self.failed?.retry_at
    }

    /// How the last change went, or whether the tracker has what it should if there was none.
    ///
    /// # Errors
    ///
    /// Why it didn't work.
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures
            *final(self) == old(self).without_refusal(),
            result == match old(self).shown_result() {
                Some(error) => Err::<(), ExposureError>(error),
                None => Ok(()),
            },
    ))]
    pub fn result(&mut self) -> Result<(), ExposureError> {
        if let Some(error) = self.refused.take() {
            return Err(error);
        }
        match self.error() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Why the tracker doesn't have the exposure it should have.
    #[cfg_attr(verus_only, verus_spec(error => ensures error == self.shown_error()))]
    #[must_use]
    pub fn error(&self) -> Option<ExposureError> {
        if self.is_supported() {
            Some(self.failed?.error)
        } else {
            None
        }
    }

    #[cfg_attr(verus_only, verus_spec(mode => ensures mode == self.last_memory().mode))]
    #[must_use]
    pub const fn mode(&self) -> ExposureMode {
        self.memory.mode
    }

    #[cfg_attr(verus_only, verus_spec(own => ensures own == self.known_own()))]
    #[must_use]
    pub const fn own(&self) -> Option<ScreenExposurePreset> {
        self.memory.own
    }

    /// Whether the tracker takes an exposure and gain, as far as it said.
    #[cfg_attr(verus_only, verus_spec(supported => ensures supported == self.takes_exposures()))]
    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.last_said() == Some(true)
    }

    #[cfg_attr(verus_only, verus_spec(result => ensures result == (if self.supported is Some { self.supported } else { self.supported_before })))]
    fn last_said(&self) -> Option<bool> {
        if self.supported.is_some() {
            self.supported
        } else {
            self.supported_before
        }
    }

    /// Whether the tracker has what it should have.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.missing(self.goal()).is_none()
    }

    /// Whether the exposure and gain in the tracker's settings are known, or never matter.
    #[cfg_attr(verus_only, verus_spec(known => ensures known == self.knows_settings()))]
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.has.is_some() || self.supported == Some(false)
    }

    /// Whether the tracker has its group's exposure.
    #[must_use]
    pub fn is_on_group(&self) -> bool {
        let Some(has) = self.has else {
            return false;
        };
        self.memory.mode == ExposureMode::Group
            && self.group == Some(has.preset)
            && self.failed.is_none()
    }

    /// The tracker's own exposure, if it has something in place of it right now.
    #[cfg_attr(verus_only, verus_spec(own =>
        ensures own == if self.is_replaced() { self.known_own() } else { None },
    ))]
    #[must_use]
    pub fn replaced_own(&self) -> Option<ScreenExposurePreset> {
        if self.has.is_some() && self.memory.replaced_by.is_some() {
            self.memory.own
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: ScreenExposurePreset = ScreenExposurePreset {
        exposure_us: 500,
        gain: 2,
    };
    const GROUP: ScreenExposurePreset = ScreenExposurePreset {
        exposure_us: 6_000,
        gain: 5,
    };

    const NOW: Time = Time { millis: 5_000 };

    const fn after(delay: u64) -> Time {
        Time {
            millis: NOW.millis + delay,
        }
    }

    /// Plays the handler for a tracker that says it has `reported` and otherwise answers `answer`.
    /// Returns the steps that it took.
    fn play(
        control: &mut ExposureControl,
        now: Time,
        reported: ScreenExposurePreset,
        answer: Result<(), ExposureError>,
    ) -> Vec<Step> {
        let mut steps = Vec::new();
        while let Some(step) = control.next_step(now) {
            steps.push(step);
            let answer = match step {
                Step::Remember(_) => continue,
                Step::Ask(Question::Support) => Ok(Answer::Supported(true)),
                Step::Ask(Question::Settings) => Ok(Answer::Settings(reported)),
                Step::Ask(Question::Use(_) | Question::Auto(_)) => answer.map(|()| Answer::Done),
            };
            control.answered(now, answer);
        }
        steps
    }

    fn in_group(memory: Memory) -> ExposureControl {
        let mut control = ExposureControl::new(memory);
        control.set_group(Some(GROUP));
        control
    }

    /// Odyssey can end at any moment, and the tracker then has the group's exposure.
    #[test]
    fn what_is_sent_is_remembered_first() {
        let mut control = in_group(Memory::default());
        let own = Memory {
            own: Some(OWN),
            ..Memory::default()
        };
        assert_eq!(
            play(&mut control, NOW, OWN, Ok(())),
            [
                Step::Ask(Question::Support),
                Step::Ask(Question::Settings),
                Step::Remember(Memory {
                    unconfirmed: Some(GROUP),
                    ..own
                }),
                Step::Ask(Question::Use(GROUP)),
                Step::Remember(Memory {
                    replaced_by: Some(GROUP),
                    ..own
                }),
            ]
        );
    }

    #[test]
    fn a_tracker_that_stayed_on_still_reports_the_groups_exposure() {
        let away = Memory {
            own: Some(OWN),
            replaced_by: Some(GROUP),
            ..Memory::default()
        };
        let mut control = in_group(away);
        play(&mut control, NOW, GROUP, Ok(()));
        assert_eq!(control.own(), Some(OWN));

        let set_elsewhere = ScreenExposurePreset {
            exposure_us: 900,
            gain: 1,
        };
        let mut control = in_group(away);
        play(&mut control, NOW, set_elsewhere, Ok(()));
        assert_eq!(control.own(), Some(set_elsewhere));
    }

    #[test]
    fn a_busy_tracker_is_asked_again_after_a_pause() {
        let mut control = in_group(Memory::default());
        play(&mut control, NOW, OWN, Err(ExposureError::Busy));
        assert_eq!(control.error(), Some(ExposureError::Busy));

        let retry_at = after(RETRY_DELAY_MILLIS);
        assert_eq!(control.deadline(), Some(retry_at));
        let before = after(RETRY_DELAY_MILLIS - 1);
        assert_eq!(play(&mut control, before, OWN, Ok(())), []);
        play(&mut control, retry_at, OWN, Ok(()));
        assert!(control.is_on_group());
        assert_eq!((control.error(), control.deadline()), (None, None));
    }

    #[test]
    fn a_refused_exposure_waits_for_a_change() {
        let later = after(3_600_000);
        let mut control = in_group(Memory::default());
        play(&mut control, NOW, OWN, Err(ExposureError::TooLong));
        assert_eq!(control.deadline(), None);
        assert_eq!(play(&mut control, later, OWN, Ok(())), []);
        // Such as a lower frame rate.
        control.settings_changed(later);
        play(&mut control, later, OWN, Ok(()));
        assert!(control.is_on_group());
    }

    /// It can't take a group's exposure, and it keeps auto exposure as it is.
    #[test]
    fn older_firmware_is_left_alone() {
        let mut control = in_group(Memory::default());
        assert_eq!(control.next_step(NOW), Some(Step::Ask(Question::Support)));
        control.answered(NOW, Ok(Answer::Supported(false)));
        assert_eq!(control.next_step(NOW), None);
        control.change(Change::Lend);
        assert_eq!(control.next_step(NOW), None);
        assert_eq!(control.result(), Ok(()));
        control.end_change();
        control.change(Change::Own(OWN));
        assert_eq!(control.next_step(NOW), None);
        assert_eq!(control.result(), Err(ExposureError::Unsupported));
        assert_eq!(control.error(), None);
    }

    /// Only auto exposure is missing then. A register write has to reach the tracker, because
    /// nothing replaces its own exposure any more.
    #[test]
    fn the_trackers_own_is_back_even_if_auto_exposure_fails() {
        let mut control = ExposureControl::new(Memory {
            mode: ExposureMode::Auto,
            own: Some(OWN),
            replaced_by: Some(GROUP),
            unconfirmed: None,
        });
        while let Some(step) = control.next_step(NOW) {
            let answer = match step {
                Step::Remember(_) => continue,
                Step::Ask(Question::Support) => Ok(Answer::Supported(true)),
                Step::Ask(Question::Settings) => Ok(Answer::Settings(GROUP)),
                Step::Ask(Question::Use(_)) => Ok(Answer::Done),
                Step::Ask(Question::Auto(_)) => Err(ExposureError::Busy),
            };
            control.answered(NOW, answer);
        }
        assert_eq!(control.error(), Some(ExposureError::Busy));
        assert_eq!(control.replaced_own(), None);
    }
}
