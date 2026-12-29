//! Decides which exposure and gain a tracker should have, and how it gets them.
//!
//! [`ExposureControl`] has no links, tasks or clock. The handler tells it what changed, takes each
//! [`next_step`](ExposureControl::next_step), and passes on what the tracker
//! [`answered`](ExposureControl::answered).
//!
//! A tracker holds one exposure and gain at a time, so its own have to survive a group's. Answers
//! can get lost, and then only the tracker knows what it has. It is asked before anything else is
//! sent.

use std::time::Duration;

use odyssey_hub_common::config::{ExposureMode, ScreenExposurePreset, TrackerGroups};
use tokio::time::Instant;

/// Pause before an exposure that didn't get through is sent again. Sending one stops the tracker's
/// reports for a moment.
pub(super) const EXPOSURE_RETRY_DELAY: Duration = Duration::from_secs(2);

/// Why the tracker doesn't have an exposure that it should.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum ExposureError {
    #[error("Use an exposure from 100 to 12,700 µs in steps of 100 µs, and a gain from 1 to 8.")]
    OutOfRange,
    #[error("This exposure is too long for the tracker's frame rate. Shorten it and try again.")]
    TooLong,
    #[error("This needs newer tracker firmware. Update the tracker and try again.")]
    Unsupported,
    #[error("The tracker is busy. Close the camera preview and try again.")]
    Busy,
    /// It may have taken it all the same.
    #[error("The tracker didn't confirm the exposure change. Check the connection and try again.")]
    Unconfirmed,
    #[error("Reconnect the tracker before changing its exposure.")]
    NoLink,
}

impl ExposureError {
    /// Whether another try ends the same until the exposure or the tracker's settings change.
    const fn is_final(self) -> bool {
        matches!(self, Self::OutOfRange | Self::TooLong | Self::Unsupported)
    }
}

/// What Odyssey remembers about a tracker's exposure, also while the tracker is away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Memory {
    pub(super) mode: ExposureMode,
    /// The tracker's own.
    pub(super) own: Option<ScreenExposurePreset>,
    /// What the tracker has in place of its own.
    pub(super) replaced_by: Option<ScreenExposurePreset>,
    /// What was sent and not confirmed. The tracker may have it.
    pub(super) unconfirmed: Option<ScreenExposurePreset>,
}

impl Memory {
    pub(super) fn of(saved: &TrackerGroups) -> Self {
        Self {
            mode: saved.exposure,
            own: saved.own,
            replaced_by: saved.replaced_by,
            unconfirmed: saved.unconfirmed,
        }
    }

    /// Leaves the tracker's group and screens alone, because someone may be changing them.
    pub(super) const fn save_to(self, saved: &mut TrackerGroups) {
        saved.exposure = self.mode;
        saved.own = self.own;
        saved.replaced_by = self.replaced_by;
        saved.unconfirmed = self.unconfirmed;
    }
}

/// What the handler has to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// Save this before anything else happens. It needs no answer.
    Remember(Memory),
    Ask(Question),
}

/// What to ask the tracker. Each question needs an [`Answer`] or an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Question {
    /// Whether it takes an exposure and gain as one setting.
    Support,
    /// Which exposure and gain are in its settings.
    Settings,
    /// To use this exposure and gain, without auto exposure.
    Use(ScreenExposurePreset),
    /// To turn auto exposure on or off.
    Auto(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    Supported(bool),
    Settings(ScreenExposurePreset),
    Done,
}

/// A change that someone waits for. The tracker goes back to what it had if it fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Change {
    Mode(ExposureMode),
    /// Gives the tracker another exposure of its own.
    Own(ScreenExposurePreset),
    /// Has the tracker on its own exposure until [`ExposureControl::end_change`], so that it can
    /// save its settings.
    Lend,
}

/// What the tracker should have.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Has {
    preset: ScreenExposurePreset,
    /// False until it was sent on this link, or until that turned out not to be needed.
    renewed: bool,
}

#[derive(Clone, Copy, Debug)]
struct Failed {
    error: ExposureError,
    /// Another goal is tried at once.
    goal: Goal,
    /// `None` until something changes, because the tracker would refuse it again.
    retry_at: Option<Instant>,
}

#[derive(Debug)]
pub(super) struct ExposureControl {
    memory: Memory,
    /// `memory` as the handler last got it.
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

impl ExposureControl {
    pub(super) fn new(memory: Memory) -> Self {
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
    pub(super) fn connected(&mut self) {
        *self = Self {
            remembered: self.remembered,
            group: self.group,
            supported_before: self.supported.or(self.supported_before),
            ..Self::new(self.memory)
        };
    }

    /// The tracker's group has this exposure now.
    pub(super) const fn set_group(&mut self, preset: Option<ScreenExposurePreset>) {
        self.group = preset;
    }

    /// Someone asks for `change`. [`Self::result`] tells how it went once there are no more steps.
    pub(super) const fn change(&mut self, change: Change) {
        self.retry();
        self.change = Some(change);
    }

    pub(super) const fn end_change(&mut self) {
        self.change = None;
    }

    /// Someone asks for the exposure that the tracker should have, so there is no more waiting.
    pub(super) const fn retry(&mut self) {
        self.failed = None;
    }

    /// The tracker may take what it refused before, now that its settings changed.
    pub(super) const fn settings_changed(&mut self, now: Instant) {
        if let Some(failed) = &mut self.failed {
            failed.retry_at = Some(now);
        }
    }

    /// Changes the exposure and gain kept for the tracker. While others are in use, it takes effect
    /// when the tracker leaves them.
    pub(super) fn keep_own(&mut self, own: ScreenExposurePreset) {
        self.memory.own = Some(own);
    }

    /// Someone wrote the tracker's own exposure into its registers. `confirmed` is false if nobody
    /// knows whether it took it.
    pub(super) fn wrote_own(&mut self, own: ScreenExposurePreset, confirmed: bool) {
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
    pub(super) fn next_step(&mut self, now: Instant) -> Option<Step> {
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
        question.map(Step::Ask)
    }

    fn next_question(&mut self, now: Instant) -> Option<Question> {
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
        if self.failed.is_some_and(|failed| {
            failed.goal == goal && failed.retry_at.is_none_or(|retry_at| now < retry_at)
        }) {
            return None;
        }
        let question = self.missing(goal);
        if question.is_none() {
            self.reached(goal);
        }
        question
    }

    /// What to ask the tracker next to reach `goal`.
    fn missing(&self, goal: Goal) -> Option<Question> {
        let Some(supported) = self.supported else {
            return Some(Question::Support);
        };
        if supported {
            let Some(has) = self.has else {
                return Some(Question::Settings);
            };
            if let Some(preset) = goal.preset
                && (has.preset != preset || (goal.renew && !has.renewed))
            {
                return Some(Question::Use(preset));
            }
        } else if self.memory.mode == ExposureMode::Group
            && matches!(self.change, None | Some(Change::Lend))
        {
            // Such a tracker is left as it is.
            return None;
        }
        (self.auto != Some(goal.auto)).then_some(Question::Auto(goal.auto))
    }

    fn goal(&self) -> Goal {
        let own = |mode| Goal {
            preset: self.memory.own,
            replaces: false,
            auto: mode == ExposureMode::Auto,
            renew: mode == ExposureMode::Fixed,
        };
        let mode = match self.change {
            Some(Change::Own(preset)) => {
                return Goal {
                    preset: Some(preset),
                    ..own(ExposureMode::Fixed)
                };
            }
            Some(Change::Lend) => return own(self.memory.mode),
            Some(Change::Mode(mode)) => mode,
            None => self.memory.mode,
        };
        match self.group {
            Some(group) if mode == ExposureMode::Group => Goal {
                preset: Some(group),
                replaces: true,
                auto: false,
                renew: true,
            },
            _ => own(mode),
        }
    }

    /// The tracker has everything as it should.
    fn reached(&mut self, goal: Goal) {
        self.failed = None;
        if let Some(has) = &mut self.has {
            has.renewed = true;
            self.memory.replaced_by = goal.replaces.then_some(has.preset);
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
    pub(super) fn answered(&mut self, now: Instant, answer: Result<Answer, ExposureError>) {
        let Some(asked) = self.asked.take() else {
            return;
        };
        match (asked, answer) {
            (Question::Support, Ok(Answer::Supported(supported))) => {
                self.supported = Some(supported);
            }
            (Question::Settings, Ok(Answer::Settings(preset))) => self.reported(preset),
            (Question::Use(preset), Ok(Answer::Done)) => {
                self.has = Some(Has {
                    preset,
                    renewed: true,
                });
                self.auto = Some(false);
                self.memory.unconfirmed = None;
                self.memory.replaced_by = self.goal().replaces.then_some(preset);
            }
            (Question::Auto(auto), Ok(Answer::Done)) => self.auto = Some(auto),
            (_, Err(error)) => self.failed(now, asked, error),
            // The handler never mixes them up.
            (_, Ok(_)) => self.failed(now, asked, ExposureError::Unconfirmed),
        }
    }

    /// Takes in what the tracker has. It says nothing about the tracker's own if Odyssey put it
    /// there.
    fn reported(&mut self, preset: ScreenExposurePreset) {
        let memory = &mut self.memory;
        let from_odyssey = [memory.replaced_by, memory.unconfirmed].contains(&Some(preset));
        if memory.own.is_none() || (self.trusted && !from_odyssey) {
            memory.own = Some(preset);
        }
        memory.replaced_by = (memory.own != Some(preset)).then_some(preset);
        memory.unconfirmed = None;
        self.has = Some(Has {
            preset,
            renewed: false,
        });
    }

    fn failed(&mut self, now: Instant, asked: Question, error: ExposureError) {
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
        self.failed = Some(Failed {
            error,
            goal: self.goal(),
            retry_at: (!error.is_final()).then(|| now + EXPOSURE_RETRY_DELAY),
        });
    }

    /// When to ask for [`next_step`](Self::next_step) again if nothing changes before.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.failed?.retry_at
    }

    /// How the last change went, or whether the tracker has what it should if there was none.
    pub(super) fn result(&mut self) -> Result<(), ExposureError> {
        match self.refused.take().or(self.error()) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Why the tracker doesn't have the exposure it should have.
    pub(super) fn error(&self) -> Option<ExposureError> {
        self.failed
            .filter(|_| self.is_supported())
            .map(|failed| failed.error)
    }

    pub(super) const fn mode(&self) -> ExposureMode {
        self.memory.mode
    }

    pub(super) const fn own(&self) -> Option<ScreenExposurePreset> {
        self.memory.own
    }

    /// Whether the tracker takes an exposure and gain, as far as it said.
    pub(super) fn is_supported(&self) -> bool {
        self.supported.or(self.supported_before) == Some(true)
    }

    /// Whether the tracker has what it should have.
    pub(super) fn is_settled(&self) -> bool {
        self.missing(self.goal()).is_none()
    }

    /// Whether the exposure and gain in the tracker's settings are known, or never matter.
    pub(super) fn is_known(&self) -> bool {
        self.has.is_some() || self.supported == Some(false)
    }

    /// Whether the tracker has its group's exposure.
    pub(super) fn is_on_group(&self) -> bool {
        self.memory.mode == ExposureMode::Group
            && self.group.is_some()
            && self.has.map(|has| has.preset) == self.group
            && self.failed.is_none()
    }

    /// The tracker's own exposure, if it has something in place of it right now.
    pub(super) fn replaced_own(&self) -> Option<ScreenExposurePreset> {
        self.memory
            .own
            .filter(|_| self.has.is_some() && self.memory.replaced_by.is_some())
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

    /// Plays the handler for a tracker that says it has `reported` and otherwise answers `answer`.
    /// Returns the steps that it took.
    fn play(
        control: &mut ExposureControl,
        now: Instant,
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
            play(&mut control, Instant::now(), OWN, Ok(())),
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
        play(&mut control, Instant::now(), GROUP, Ok(()));
        assert_eq!(control.own(), Some(OWN));

        let set_elsewhere = ScreenExposurePreset {
            exposure_us: 900,
            gain: 1,
        };
        let mut control = in_group(away);
        play(&mut control, Instant::now(), set_elsewhere, Ok(()));
        assert_eq!(control.own(), Some(set_elsewhere));
    }

    #[test]
    fn a_busy_tracker_is_asked_again_after_a_pause() {
        let start = Instant::now();
        let mut control = in_group(Memory::default());
        play(&mut control, start, OWN, Err(ExposureError::Busy));
        assert_eq!(control.error(), Some(ExposureError::Busy));

        let retry_at = start + EXPOSURE_RETRY_DELAY;
        assert_eq!(control.deadline(), Some(retry_at));
        let before = retry_at - Duration::from_millis(1);
        assert_eq!(play(&mut control, before, OWN, Ok(())), []);
        play(&mut control, retry_at, OWN, Ok(()));
        assert!(control.is_on_group());
        assert_eq!((control.error(), control.deadline()), (None, None));
    }

    #[test]
    fn a_refused_exposure_waits_for_a_change() {
        let now = Instant::now();
        let later = now + Duration::from_secs(3600);
        let mut control = in_group(Memory::default());
        play(&mut control, now, OWN, Err(ExposureError::TooLong));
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
        let now = Instant::now();
        let mut control = in_group(Memory::default());
        assert_eq!(control.next_step(now), Some(Step::Ask(Question::Support)));
        control.answered(now, Ok(Answer::Supported(false)));
        assert_eq!(control.next_step(now), None);
        control.change(Change::Lend);
        assert_eq!(control.next_step(now), None);
        assert_eq!(control.result(), Ok(()));
        control.end_change();
        control.change(Change::Own(OWN));
        assert_eq!(control.next_step(now), None);
        assert_eq!(control.result(), Err(ExposureError::Unsupported));
        assert_eq!(control.error(), None);
    }
}
