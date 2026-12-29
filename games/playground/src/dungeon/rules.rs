//! Rules of the fight against the jailer. Everyone plays together: the hearts belong to the group,
//! and the points to each player.

use super::group::Group;
use crate::dice::Dice;
use crate::players::Shooter;

const LOCKS: usize = 3;
/// Hits for each player that break a lock, and that beat the jailer once its head is free.
const LOCK_HITS: u32 = 4;
const HEAD_HITS: u32 = 16;
/// Shots do not count in this time, so that the players see the jailer before they wake it. The
/// screen is still dark when they enter.
const GRACE: f32 = 1.0;
/// Seconds after which the jailer wakes by itself, so that a fight ends when someone walks away.
const SLEEP: f32 = 20.0;
/// Seconds to look at the end of the fight.
const PAUSE: f32 = 2.0;
/// Distances from the glass, in meters. Closer than `NEAR`, the raised key leaves the screen.
const START: f32 = 8.4;
const NEAR: f32 = 6.4;
const WALK_SPEED: f32 = 0.8;
/// Speed and time of the step back when the jailer staggers.
const RECOIL_SPEED: f32 = 1.2;
const RECOIL: f32 = 0.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Asleep,
    Waking,
    Ready,
    Walking,
    Slam,
    Sweep,
    Staggering,
    Dying,
    /// It has beaten the players.
    Roaring,
}

impl Act {
    pub(crate) const fn clip(self) -> &'static str {
        match self {
            Self::Asleep => "sleep",
            Self::Waking | Self::Roaring => "wake",
            Self::Ready => "idle",
            Self::Walking => "walk",
            Self::Slam => "slam",
            Self::Sweep => "sweep",
            Self::Staggering => "stagger",
            Self::Dying => "die",
        }
    }

    /// Seconds at the start of the clip that are left out. It wakes up before it roars.
    pub(crate) const fn skipped(self) -> f32 {
        match self {
            Self::Roaring => 0.8,
            _ => 0.0,
        }
    }

    pub(crate) const fn repeats(self) -> bool {
        matches!(self, Self::Asleep | Self::Ready | Self::Walking)
    }

    /// Length of the clip, for the acts that end with it.
    const fn seconds(self) -> f32 {
        match self {
            Self::Waking | Self::Dying => 2.4,
            Self::Roaring => 2.4 - self.skipped(),
            Self::Slam => 2.08,
            Self::Sweep => 2.0,
            Self::Staggering => 1.29,
            Self::Asleep | Self::Ready | Self::Walking => f32::INFINITY,
        }
    }

    /// When the key arrives.
    const fn strike(self) -> Option<f32> {
        match self {
            Self::Slam => Some(1.68),
            Self::Sweep => Some(1.6),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Lock(usize),
    Cage,
    Head,
    Key,
    Lantern,
    Body,
}

impl Part {
    /// Reads the name in a hurtbox.
    pub(crate) fn named(name: &str) -> Self {
        match name {
            "lock_0" => Self::Lock(0),
            "lock_1" => Self::Lock(1),
            "lock_2" => Self::Lock(2),
            "cage" => Self::Cage,
            "head" => Self::Head,
            "key" => Self::Key,
            "lantern" => Self::Lantern,
            _ => Self::Body,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    Woke,
    Hit {
        by: Shooter,
        part: Part,
        points: u32,
    },
    /// A shot at a part that it cannot hurt now.
    Clang(Part),
    Missed,
    LockBroke(usize),
    CageOpened,
    LanternOut,
    /// The players stopped an attack.
    Blocked {
        by: Shooter,
    },
    /// An attack arrived, and the group lost a heart.
    Hurt,
    Beaten,
    Lost,
    Finished,
}

#[derive(Debug, Clone)]
pub(crate) struct Fight {
    pub(crate) act: Act,
    /// Counts the acts, because one can follow itself.
    pub(crate) turn: u32,
    /// Seconds in this act, in the time of its clip.
    since: f32,
    /// How fast the clip plays.
    pub(crate) speed: f32,
    clock: f32,
    /// Hits that one lock and the head take from this group.
    whole: [u32; 2],
    /// Hits that stop an attack, and the times between two attacks as a multiple of the normal ones.
    guard: u32,
    pace: f32,
    /// Hits left.
    locks: [u32; LOCKS],
    head: u32,
    key: u32,
    lantern: bool,
    struck: bool,
    /// The last attack was a sweep.
    sweeps: bool,
    /// Distance of the jailer from the glass.
    pub(crate) away: f32,
    finished: bool,
    dice: Dice,
}

impl Fight {
    pub(crate) const fn new(seed: u32) -> Self {
        Self {
            act: Act::Asleep,
            turn: 0,
            since: 0.0,
            speed: 1.0,
            clock: 0.0,
            whole: [LOCK_HITS, HEAD_HITS],
            guard: 2,
            pace: 1.0,
            locks: [LOCK_HITS; LOCKS],
            head: HEAD_HITS,
            key: 0,
            lantern: true,
            struck: false,
            sweeps: false,
            away: START,
            finished: false,
            dice: Dice::new(seed),
        }
    }

    pub(crate) fn won(&self) -> bool {
        self.act == Act::Dying
    }

    /// It is awake and can attack.
    pub(crate) const fn fierce(&self) -> bool {
        !matches!(self.act, Act::Asleep | Act::Dying | Act::Roaring)
    }

    fn over(&self) -> bool {
        matches!(self.act, Act::Dying | Act::Roaring)
    }

    fn locks_left(&self) -> usize {
        self.locks.iter().filter(|hits| **hits > 0).count()
    }

    /// The share of the jailer's strength that is left. Locks count for half of it.
    pub(crate) fn strength(&self) -> f32 {
        let [lock, head] = self.whole;
        let share = |left: u32, whole: u32| left as f32 / whole as f32;
        let locks = share(self.locks.iter().sum(), lock * LOCKS as u32);
        f32::midpoint(locks, share(self.head, head))
    }

    /// The share of the time that is left to stop an attack.
    pub(crate) fn warning(&self) -> Option<f32> {
        let strike = self.act.strike().filter(|_| !self.struck)?;
        Some((1.0 - self.since / strike).clamp(0.0, 1.0))
    }

    /// A shot from `ago` seconds before now can still stop the attack.
    fn stoppable(&self, ago: f32) -> bool {
        let strike = self.act.strike();
        strike.is_some_and(|strike| self.since - ago * self.speed < strike)
    }

    /// What the players should do now.
    pub(crate) fn goal(&self) -> String {
        match (self.act, self.locks_left()) {
            (Act::Asleep, _) => "Find the jailer. A shot wakes it.".into(),
            (Act::Dying, _) => "The jailer is beaten".into(),
            (Act::Roaring, _) => "The jailer wins".into(),
            _ if self.warning().is_some() => "Shoot the key to stop the attack".into(),
            (_, 0) => "Shoot its head".into(),
            (_, 1) => "Break the last lock".into(),
            (_, left) => format!("Break the {left} locks"),
        }
    }

    fn begin(&mut self, act: Act) {
        self.act = act;
        self.turn += 1;
        self.since = 0.0;
        self.speed = match act.strike() {
            Some(_) => 1.0 / self.pace,
            None => 1.0,
        };
        self.struck = false;
        self.key = self.guard;
    }

    /// The keys of the group open as many locks.
    fn wake(&mut self, keys: u32) -> Vec<Event> {
        self.begin(Act::Waking);
        let mut events = vec![Event::Woke];
        for (index, hits) in self.locks.iter_mut().enumerate().take(keys as usize) {
            *hits = 0;
            events.push(Event::LockBroke(index));
        }
        events
    }

    /// Seconds between two attacks. They get shorter as the locks break.
    fn rest(&self) -> f32 {
        (0.7 + 0.2 * self.locks_left() as f32) * self.pace
    }

    fn attack(&mut self) {
        // Usually the other attack, so that the players cannot count on either.
        if self.dice.roll(4) > 0 {
            self.sweeps = !self.sweeps;
        }
        self.begin(if self.sweeps { Act::Sweep } else { Act::Slam });
    }

    /// `players` is the number of people who can shoot now. The strength of the jailer follows it
    /// until the fight starts.
    pub(crate) fn advance(
        &mut self,
        group: &mut Group,
        seconds: f32,
        players: usize,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if self.finished {
            return events;
        }
        self.clock += seconds;
        self.since += seconds * self.speed;
        (self.guard, self.pace) = (group.guard(players), group.pace);
        if self.act == Act::Asleep {
            let players = players.max(1) as u32;
            self.whole = [LOCK_HITS, HEAD_HITS].map(|hits| group.scaled(hits * players));
            self.locks = [self.whole[0]; LOCKS];
            self.head = self.whole[1];
        }
        match self.act {
            Act::Asleep if self.since >= SLEEP => events.extend(self.wake(group.keys)),
            Act::Ready if self.since >= self.rest() => {
                if self.away > NEAR {
                    self.begin(Act::Walking);
                } else {
                    self.attack();
                }
            }
            Act::Walking => {
                self.away = (self.away - WALK_SPEED * seconds).max(NEAR);
                if self.away <= NEAR {
                    self.attack();
                }
            }
            Act::Staggering if self.since < RECOIL => {
                self.away = (self.away + RECOIL_SPEED * seconds).min(START);
            }
            Act::Slam | Act::Sweep if self.warning() == Some(0.0) => {
                self.struck = true;
                group.hurt();
                events.push(Event::Hurt);
            }
            _ => {}
        }
        if self.over() {
            if self.since >= self.act.seconds() + PAUSE {
                self.finished = true;
                events.push(Event::Finished);
            }
        } else if self.since >= self.act.seconds() {
            if group.hearts == 0 {
                self.begin(Act::Roaring);
                events.push(Event::Lost);
            } else {
                self.begin(Act::Ready);
            }
        }
        events
    }

    /// `part` is what the shot met, if it met the jailer. It was fired `ago` seconds before now.
    pub(crate) fn shoot(
        &mut self,
        group: &mut Group,
        by: Shooter,
        part: Option<Part>,
        ago: f32,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if self.clock < GRACE || self.over() || group.fallen() {
            return events;
        }
        if self.act == Act::Asleep {
            events.extend(self.wake(group.keys));
        }
        let points = match part {
            None => {
                events.push(Event::Missed);
                0
            }
            Some(Part::Lock(index)) if self.locks[index] > 0 => {
                self.locks[index] = self.locks[index].saturating_sub(group.power);
                if self.locks[index] > 0 {
                    50
                } else {
                    events.push(Event::LockBroke(index));
                    if self.locks_left() == 0 {
                        events.push(Event::CageOpened);
                    }
                    self.begin(Act::Staggering);
                    150
                }
            }
            Some(Part::Head) if self.locks_left() == 0 => {
                self.head = self.head.saturating_sub(group.power);
                if self.head > 0 {
                    50
                } else {
                    events.push(Event::Beaten);
                    self.begin(Act::Dying);
                    500
                }
            }
            Some(Part::Key) if self.stoppable(ago) => {
                self.key -= 1;
                if self.key > 0 {
                    25
                } else {
                    events.push(Event::Blocked { by });
                    if self.struck {
                        group.spare();
                    }
                    self.begin(Act::Staggering);
                    100
                }
            }
            Some(Part::Lantern) if self.lantern => {
                self.lantern = false;
                events.push(Event::LanternOut);
                self.begin(Act::Staggering);
                100
            }
            // A lock can break just before the shot that hits it counts.
            Some(Part::Body | Part::Lock(_)) => 10,
            Some(part) => {
                events.push(Event::Clang(part));
                0
            }
        };
        group.count(by, points);
        if let Some(part) = part.filter(|_| points > 0) {
            events.insert(0, Event::Hit { by, part, points });
        }
        events
    }
}

#[cfg(test)]
mod tests;
