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
mod tests {
    use std::fmt::Write as _;

    use expect_test::expect;

    use super::super::sounds::CUES;
    use super::super::sounds::tests::clips;
    use super::*;
    use crate::rules::Score;

    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const TWO: Shooter = Shooter::Tracker([2; 6]);
    const FRAME: f32 = 1.0 / 60.0;

    /// Plays a fight with one shot every `pace` seconds at what `aim` chooses.
    fn play(pace: f32, aim: impl Fn(&Fight) -> Option<Part>) -> (Fight, String) {
        let (mut fight, mut group) = (Fight::new(7), Group::default());
        let mut log = String::new();
        let mut next = 2.0;
        while !fight.finished {
            assert!(fight.clock < 300.0, "the fight never ends");
            let act = fight.turn;
            // `Run` does this for the group.
            group.heal(FRAME);
            let mut events = fight.advance(&mut group, FRAME, 1);
            if fight.clock >= next {
                next += pace;
                events.extend(fight.shoot(&mut group, ONE, aim(&fight), 0.0));
            }
            for event in events {
                if !matches!(event, Event::Hit { .. } | Event::Clang(_) | Event::Missed) {
                    let _ = writeln!(log, "{:5.1} {event:?}", fight.clock);
                }
            }
            if fight.turn != act && fight.act.strike().is_some() {
                let _ = writeln!(log, "{:5.1} {:?}", fight.clock, fight.act);
            }
        }
        let score = *Score::of(&mut group.scores, ONE);
        let _ = writeln!(
            log,
            "{} hearts, {} points, {} shots",
            group.hearts, score.points, score.shots
        );
        (fight, log)
    }

    /// Stops every attack, and otherwise shoots at what matters.
    fn careful(fight: &Fight) -> Part {
        if fight.warning().is_some() {
            return Part::Key;
        }
        let lock = fight.locks.iter().position(|hits| *hits > 0);
        lock.map_or(Part::Head, Part::Lock)
    }

    #[test]
    fn the_swing_and_the_strength_of_the_jailer_follow_the_pace() {
        let measure = |pace: f32| {
            let mut fight = Fight::new(1);
            let mut group = Group {
                pace,
                ..Group::default()
            };
            while fight.warning().is_none() {
                fight.advance(&mut group, FRAME, 2);
            }
            let (guard, start) = (fight.key, fight.clock);
            while !fight.struck {
                fight.advance(&mut group, FRAME, 2);
            }
            (guard, fight.head, fight.clock - start)
        };
        let [fast, normal, slow] = [0.7, 1.0, 1.8].map(measure);
        assert_eq!([fast.0, normal.0, slow.0], [3, 3, 2]);
        assert_eq!([fast.1, normal.1, slow.1], [46, 32, 18]);
        assert!(fast.2 < normal.2 && normal.2 < slow.2, "{fast:?} {slow:?}");
    }

    #[test]
    fn a_careful_player_wins() {
        let (fight, log) = play(0.8, |fight| Some(careful(fight)));
        assert!(fight.won());
        expect![[r#"
              2.0 Woke
              4.4 LockBroke(0)
              7.6 LockBroke(1)
             10.8 LockBroke(2)
             10.8 CageOpened
             14.7 Sweep
             15.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             18.2 Sweep
             19.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             22.2 Sweep
             23.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             26.2 Sweep
             27.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             30.0 Beaten
             34.4 Finished
            5 hearts, 2650 points, 36 shots
        "#]]
        .assert_eq(&log);
    }

    #[test]
    fn a_player_who_ignores_the_key_loses() {
        let (fight, log) = play(4.0, |_| Some(Part::Body));
        assert!(!fight.won());
        expect![[r#"
              2.0 Woke
              8.3 Sweep
              9.9 Hurt
             11.8 Sweep
             13.8 Hurt
             16.1 Sweep
             18.5 Hurt
             21.3 Sweep
             24.0 Hurt
             27.1 Sweep
             30.0 Hurt
             30.7 Lost
             34.3 Finished
            0 hearts, 80 points, 8 shots
        "#]]
        .assert_eq(&log);
    }

    #[test]
    fn the_fight_ends_when_nobody_shoots() {
        let (fight, _) = play(f32::INFINITY, |_| None);
        assert!(!fight.won());
        assert!(fight.clock < 60.0, "{}", fight.clock);
    }

    #[test]
    fn a_key_opens_a_lock_and_a_scroll_makes_shots_stronger() {
        let mut group = Group {
            keys: 1,
            power: 2,
            ..Group::default()
        };
        let mut fight = Fight::new(1);
        fight.advance(&mut group, GRACE, 1);
        let woke = [Event::Woke, Event::LockBroke(0), Event::Missed];
        assert_eq!(fight.shoot(&mut group, ONE, None, 0.0), woke);
        fight.shoot(&mut group, ONE, Some(Part::Lock(1)), 0.0);
        assert_eq!(fight.locks, [0, LOCK_HITS - 2, LOCK_HITS]);
    }

    fn awake(players: usize) -> (Fight, Group) {
        let (mut fight, mut group) = (Fight::new(1), Group::default());
        fight.advance(&mut group, GRACE, players);
        let woke = [Event::Woke, Event::Missed];
        assert_eq!(fight.shoot(&mut group, ONE, None, 0.0), woke);
        (fight, group)
    }

    #[test]
    fn a_shot_at_the_start_does_not_wake_the_jailer() {
        let (mut fight, mut group) = (Fight::new(1), Group::default());
        fight.advance(&mut group, GRACE * 0.9, 1);
        assert_eq!(fight.shoot(&mut group, ONE, Some(Part::Body), 0.0), []);
        assert_eq!((fight.act, group.scores.len()), (Act::Asleep, 0));
    }

    #[test]
    fn the_head_is_safe_until_every_lock_is_broken() {
        let (mut fight, mut group) = awake(1);
        for lock in 0..LOCKS {
            assert_eq!(
                fight.shoot(&mut group, ONE, Some(Part::Head), 0.0),
                [Event::Clang(Part::Head)]
            );
            let mut events = Vec::new();
            for _ in 0..LOCK_HITS {
                events = fight.shoot(&mut group, ONE, Some(Part::Lock(lock)), 0.0);
            }
            assert!(events.contains(&Event::LockBroke(lock)), "{events:?}");
            assert_eq!(events.contains(&Event::CageOpened), lock == LOCKS - 1);
            assert_eq!(fight.act, Act::Staggering);
        }
        let hit = fight.shoot(&mut group, ONE, Some(Part::Head), 0.0);
        assert!(
            matches!(hit[..], [Event::Hit { points: 50, .. }]),
            "{hit:?}"
        );
    }

    #[test]
    fn a_group_needs_more_hits_and_one_missing_keeps_the_streak_of_another() {
        let (mut fight, mut group) = awake(2);
        for _ in 0..LOCK_HITS * 2 - 1 {
            fight.shoot(&mut group, ONE, Some(Part::Lock(0)), 0.0);
        }
        fight.shoot(&mut group, TWO, None, 0.0);
        let score = Score::of(&mut group.scores, ONE);
        assert_eq!(score.streak, LOCK_HITS * 2 - 1);
        assert_eq!(fight.act, Act::Waking);
        let broken = fight.shoot(&mut group, TWO, Some(Part::Lock(0)), 0.0);
        assert!(broken.contains(&Event::LockBroke(0)), "{broken:?}");
    }

    #[test]
    fn an_attack_is_stopped_only_before_it_arrives() {
        for late in [false, true] {
            let (mut fight, mut group) = awake(1);
            fight.begin(Act::Slam);
            let strike = Act::Slam.strike().unwrap();
            let events = fight.advance(&mut group, strike + if late { 0.01 } else { -0.01 }, 1);
            assert_eq!(events, if late { vec![Event::Hurt] } else { vec![] });
            fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
            let second = fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
            assert_eq!(second.contains(&Event::Blocked { by: ONE }), !late);
            let whole = Group::default().hearts;
            assert_eq!(group.hearts, whole - u32::from(late));
        }
    }

    #[test]
    fn a_shot_that_is_reported_late_still_stops_the_attack() {
        for (ago, stops) in [(0.2, true), (0.05, false)] {
            let (mut fight, mut group) = awake(1);
            group.hearts = 1;
            fight.begin(Act::Slam);
            fight.advance(&mut group, Act::Slam.strike().unwrap() - 0.01, 1);
            fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
            assert_eq!(fight.advance(&mut group, 0.1, 1), [Event::Hurt]);
            let events = fight.shoot(&mut group, ONE, Some(Part::Key), ago);
            assert_eq!(events.contains(&Event::Blocked { by: ONE }), stops);
            assert_eq!(group.hearts, u32::from(stops));
        }
    }

    #[test]
    fn a_sleeping_jailer_is_whole_and_the_key_follows_who_is_left() {
        let (mut fight, mut group) = (Fight::new(1), Group::default());
        fight.advance(&mut group, GRACE, 4);
        assert!(
            (fight.strength() - 1.0).abs() < 1e-6,
            "{}",
            fight.strength()
        );
        fight.shoot(&mut group, ONE, None, 0.0);
        fight.advance(&mut group, FRAME, 1);
        fight.begin(Act::Slam);
        fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
        let second = fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
        assert!(second.contains(&Event::Blocked { by: ONE }), "{second:?}");
    }

    #[test]
    fn acts_last_as_long_as_their_clips_and_strike_with_their_sound() {
        let clips = clips("jailer");
        for act in [
            Act::Waking,
            Act::Slam,
            Act::Sweep,
            Act::Staggering,
            Act::Dying,
            Act::Roaring,
        ] {
            let (_, long) = clips.iter().find(|(name, _)| name == act.clip()).unwrap();
            let off = (act.seconds() + act.skipped() - *long as f32).abs();
            assert!(off < 0.03, "{act:?} is {off} s off its clip");
        }
        let slam = CUES.iter().find(|cue| cue.3 == "jailer_slam").unwrap();
        assert_eq!(Act::Slam.strike(), Some(slam.2));
    }
}
