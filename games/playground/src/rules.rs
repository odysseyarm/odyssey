//! Rules of the games. Skim is a timed round of targets, some of which can only be seen by
//! leaning or in the water's reflection. Steady is ten careful shots at one ringed plate.

use bevy::math::Vec3;
use bevy::prelude::Resource;

use crate::dice::Dice;
use crate::optics::{self, Path, Shape};
use crate::plates::{self, Plate, Sight};
use crate::players::Shooter;

pub(crate) const ROUND_SECONDS: f32 = 60.0;
const COUNTDOWN: f32 = 3.0;
const HITS_PER_MULTIPLIER: u32 = 3;
const MAX_MULTIPLIER: u32 = 5;
const SKIP_BONUS: u32 = 100;
pub(crate) const STEADY_SHOTS: u32 = 10;
const RINGS: u32 = 10;
/// Time to look at the plates after the last shot.
const STEADY_PAUSE: f32 = 4.0;
/// Steady has no time limit, but it must end when someone walks away.
const STEADY_IDLE: f32 = 30.0;
/// Seconds of warning before that.
const STEADY_WARNING: f32 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Skim,
    Steady,
}

impl Mode {
    /// Every game, in the order the picker shows them.
    pub(crate) const ALL: [Self; 2] = [Self::Skim, Self::Steady];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Skim => "Skim",
            Self::Steady => "Steady",
        }
    }

    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::Skim => "Hit targets as they appear. Some hide, and some show only in the water.",
            Self::Steady => "Take careful shots at your own plate. The center scores the most.",
        }
    }

    pub(crate) fn length(self) -> String {
        match self {
            Self::Skim => format!("{ROUND_SECONDS:.0} seconds"),
            Self::Steady => format!("{STEADY_SHOTS} shots each"),
        }
    }
}

/// Fixed obstacles, as centers and half extents.
pub(crate) const PILLARS: [(Vec3, Vec3); 2] = [
    (Vec3::new(-0.38, -0.3, -1.2), Vec3::new(0.08, 1.0, 0.08)),
    (Vec3::new(0.38, -0.3, -1.2), Vec3::new(0.08, 1.0, 0.08)),
];
/// They hang above the water, so what is behind them shows only in the reflection.
pub(crate) const BAFFLES: [(Vec3, Vec3); 2] = [
    (Vec3::new(-1.35, 0.275, -3.0), Vec3::new(0.42, 0.275, 0.05)),
    (Vec3::new(1.35, 0.275, -3.0), Vec3::new(0.42, 0.275, 0.05)),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Float,
    Sunk,
    Lean,
    Mirror,
    Plate,
}

impl Kind {
    const fn points(self) -> u32 {
        match self {
            Self::Float => 100,
            Self::Sunk => 150,
            Self::Lean => 200,
            Self::Mirror => 300,
            Self::Plate => RINGS,
        }
    }

    fn slots(self) -> &'static [Vec3] {
        const FLOAT: [Vec3; 4] = [
            Vec3::new(0.0, -0.18, -3.4),
            Vec3::new(-0.55, 0.42, -4.6),
            Vec3::new(0.6, 0.5, -5.2),
            Vec3::new(0.05, 0.75, -6.4),
        ];
        const SUNK: [Vec3; 3] = [
            Vec3::new(-0.9, -0.85, -2.5),
            Vec3::new(0.0, -0.95, -2.7),
            Vec3::new(0.95, -0.85, -2.5),
        ];
        /// Each sits on the line from the design eye through a pillar.
        const LEAN: [Vec3; 2] = [Vec3::new(-0.772, 0.12, -4.5), Vec3::new(0.772, 0.12, -4.5)];
        const MIRROR: [Vec3; 2] = [Vec3::new(-2.16, 0.13, -6.0), Vec3::new(2.16, 0.13, -6.0)];
        match self {
            Self::Float => &FLOAT,
            Self::Sunk => &SUNK,
            Self::Lean => &LEAN,
            Self::Mirror => &MIRROR,
            Self::Plate => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Target {
    pub(crate) id: u32,
    pub(crate) kind: Kind,
    pub(crate) center: Vec3,
    pub(crate) radius: f32,
    slot: usize,
    leaves_at: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Event {
    Started,
    Appeared(Target),
    Left(Target),
    Hit {
        by: Shooter,
        target: Target,
        points: u32,
        skips: u32,
    },
    /// A shot on the plate, which stays up.
    Marked {
        by: Shooter,
        ring: u32,
    },
    /// A shot on someone else's plate, which costs nothing.
    WrongPlate {
        by: Shooter,
    },
    Missed {
        by: Shooter,
    },
    Finished,
}

/// One player's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Score {
    pub(crate) shooter: Shooter,
    pub(crate) points: u32,
    pub(crate) shots: u32,
    pub(crate) hits: u32,
    pub(crate) skip_hits: u32,
    pub(crate) bullseyes: u32,
    pub(crate) streak: u32,
    pub(crate) best_streak: u32,
}

impl Score {
    const fn new(shooter: Shooter) -> Self {
        Self {
            shooter,
            points: 0,
            shots: 0,
            hits: 0,
            skip_hits: 0,
            bullseyes: 0,
            streak: 0,
            best_streak: 0,
        }
    }

    /// The score of a player, which starts with their first shot.
    pub(crate) fn of(scores: &mut Vec<Self>, shooter: Shooter) -> &mut Self {
        let index = scores.iter().position(|score| score.shooter == shooter);
        let index = index.unwrap_or_else(|| {
            scores.push(Self::new(shooter));
            scores.len() - 1
        });
        &mut scores[index]
    }

    /// Counts a shot. One without points is a miss, which ends the streak.
    pub(crate) fn count(&mut self, points: u32) {
        self.shots += 1;
        if points > 0 {
            self.points += points;
            self.hits += 1;
            self.streak += 1;
            self.best_streak = self.best_streak.max(self.streak);
        } else {
            self.streak = 0;
        }
    }

    pub(crate) fn multiplier(&self) -> u32 {
        (1 + self.streak / HITS_PER_MULTIPLIER).min(MAX_MULTIPLIER)
    }

    /// Percentage of shots that hit.
    pub(crate) fn accuracy(&self) -> u32 {
        (self.hits * 100).checked_div(self.shots).unwrap_or(0)
    }
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct Round {
    mode: Mode,
    /// The players of Steady, in the order of their numbers.
    seats: Vec<Shooter>,
    /// The players who can shoot now.
    present: Vec<Shooter>,
    plates: Vec<Plate>,
    last_shot: f32,
    /// When the last shot of Steady was decided.
    over: Option<f32>,
    /// Seconds since play started. Negative during the countdown.
    pub(crate) clock: f32,
    /// Scores in the order of the first shots.
    pub(crate) scores: Vec<Score>,
    targets: Vec<Target>,
    pub(crate) rules: Rules,
    next_at: f32,
    next_id: u32,
    dice: Dice,
}

/// Limits on the kinds of targets. They can change during a round, when a tracker joins or
/// leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rules {
    /// Without ray-traced reflections nobody could find a mirror target.
    pub(crate) reflections: bool,
    /// The view stays still for a group, so nobody could look around a pillar.
    pub(crate) leaning: bool,
}

impl Rules {
    const fn allow(self, kind: Kind) -> bool {
        match kind {
            Kind::Float | Kind::Sunk | Kind::Plate => true,
            Kind::Lean => self.leaning,
            Kind::Mirror => self.reflections,
        }
    }
}

impl Round {
    pub(crate) fn new(mode: Mode, seed: u32, rules: Rules) -> Self {
        Self {
            mode,
            seats: Vec::new(),
            present: Vec::new(),
            plates: Vec::new(),
            last_shot: 0.0,
            over: None,
            clock: -COUNTDOWN,
            scores: Vec::new(),
            targets: Vec::new(),
            rules,
            next_at: 0.0,
            next_id: 0,
            dice: Dice::unmixed(seed),
        }
    }

    pub(crate) const fn mode(&self) -> Mode {
        self.mode
    }

    pub(crate) fn finished(&self) -> bool {
        match self.mode {
            Mode::Skim => self.clock >= ROUND_SECONDS,
            Mode::Steady => self.over.is_some_and(|at| self.clock >= at + STEADY_PAUSE),
        }
    }

    /// Tells Steady who can shoot now. Plates are laid out during the countdown, or once someone
    /// can play, and then keep their size, so someone who joins later shares one.
    pub(crate) fn seat(
        &mut self,
        present: Vec<Shooter>,
        aspect: f32,
        sight: Option<Sight>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if (self.clock < 0.0 || self.seats.is_empty()) && self.seats != present {
            self.last_shot = self.last_shot.max(self.clock);
            events.extend(self.targets.drain(..).map(Event::Left));
            self.plates = plates::arrange(&present, aspect, sight);
            self.seats.clone_from(&present);
            for slot in 0..self.plates.len() {
                let Plate { center, radius, .. } = self.plates[slot];
                let target = self.put(Kind::Plate, slot, center, radius, f32::INFINITY);
                events.push(Event::Appeared(target));
            }
        }
        for player in &present {
            if !self.seats.contains(player) {
                self.seats.push(*player);
                if let Some(plate) = self.plates.iter_mut().min_by_key(|p| p.owners.len()) {
                    plate.owners.push(*player);
                }
            }
        }
        self.present = present;
        events
    }

    /// Whether a player with a seat is here or has shot. A tracker that drops out for a moment
    /// comes back to its score, and one that left without a shot was never in the round.
    fn takes_part(&self, player: Shooter) -> bool {
        self.present.contains(&player) || self.shots(player) > 0
    }

    fn players(&self) -> impl Iterator<Item = Shooter> {
        let seats = self.seats.iter().copied();
        seats.filter(|player| self.takes_part(*player))
    }

    /// The plates, with the owners who take part.
    pub(crate) fn plates(&self) -> Vec<Plate> {
        let mut plates = self.plates.clone();
        for plate in &mut plates {
            plate.owners.retain(|owner| self.takes_part(*owner));
        }
        plates
    }

    /// Tells players apart when there are several.
    pub(crate) fn number(&self, shooter: Shooter) -> Option<usize> {
        let seat = self.seats.iter().position(|seat| *seat == shooter)?;
        (self.players().count() > 1).then_some(seat + 1)
    }

    pub(crate) fn shots(&self, shooter: Shooter) -> u32 {
        let score = self.scores.iter().find(|score| score.shooter == shooter);
        score.map_or(0, |score| score.shots)
    }

    /// Seconds until Steady ends because nobody shoots, once that is close.
    pub(crate) fn closing(&self) -> Option<f32> {
        let left = self.last_shot + STEADY_IDLE - self.clock;
        (self.mode == Mode::Steady && self.over.is_none() && left <= STEADY_WARNING)
            .then_some(left.max(0.0))
    }

    /// The players with the most points, once a Steady round with several players is decided.
    pub(crate) fn winners(&self) -> Vec<Shooter> {
        if self.over.is_none() || self.players().count() < 2 {
            return Vec::new();
        }
        let best = self.scores.iter().map(|score| score.points).max();
        self.scores
            .iter()
            .filter(|score| score.points > 0 && Some(score.points) == best)
            .map(|score| score.shooter)
            .collect()
    }

    fn decide(&mut self) {
        let done = !self.scores.is_empty()
            && self
                .players()
                .all(|player| self.shots(player) >= STEADY_SHOTS);
        if self.over.is_none() && (done || self.clock >= self.last_shot + STEADY_IDLE) {
            self.over = Some(self.clock);
        }
    }

    fn score(&mut self, shooter: Shooter) -> &mut Score {
        Score::of(&mut self.scores, shooter)
    }

    pub(crate) fn advance(&mut self, seconds: f32) -> Vec<Event> {
        let mut events = Vec::new();
        if self.finished() {
            return events;
        }
        let before = self.clock;
        self.clock += seconds;
        if before < 0.0 && self.clock >= 0.0 {
            events.push(Event::Started);
        }
        if self.mode == Mode::Steady {
            self.decide();
        }
        if self.finished() {
            events.extend(self.targets.drain(..).map(Event::Left));
            events.push(Event::Finished);
            return events;
        }
        let (clock, rules) = (self.clock, self.rules);
        self.targets.retain(|target| {
            let stays = target.leaves_at > clock && rules.allow(target.kind);
            if !stays {
                events.push(Event::Left(*target));
            }
            stays
        });
        if self.mode == Mode::Steady {
            return events;
        }
        while self.next_at <= self.clock {
            if let Some(target) = self.appear() {
                events.push(Event::Appeared(target));
            }
            // From one every 1.6 s to one every 0.7 s.
            self.next_at += 1.6 - 0.9 * (self.next_at / ROUND_SECONDS);
        }
        events
    }

    /// `glass` is where the player aims on the screen plane, seen from `eye`.
    pub(crate) fn shoot(&mut self, by: Shooter, eye: Vec3, glass: Vec3) -> (Path, Vec<Event>) {
        let obstacles = PILLARS.iter().chain(&BAFFLES);
        let mut shapes: Vec<Shape> = self
            .targets
            .iter()
            .map(
                |&Target {
                     kind,
                     center,
                     radius,
                     ..
                 }| match kind {
                    Kind::Plate => Shape::Disc { center, radius },
                    _ => Shape::Sphere { center, radius },
                },
            )
            .collect();
        shapes.extend(obstacles.map(|&(center, half)| Shape::Block { center, half }));
        let path = optics::trace(glass, glass - eye, &shapes);
        if self.clock < 0.0 || self.over.is_some() || self.finished() {
            return (path, Vec::new());
        }
        let struck = path.hit.filter(|index| *index < self.targets.len());
        if self.mode == Mode::Steady {
            let target = struck.map(|index| self.targets[index]);
            let events = self.mark(by, target, path.points[path.points.len() - 1]);
            return (path, events);
        }
        let target = struck.map(|index| self.targets.remove(index));
        let score = self.score(by);
        let Some(target) = target else {
            score.count(0);
            return (path, vec![Event::Missed { by }]);
        };
        let skips = path.skips;
        let bonus = if skips > 0 { SKIP_BONUS } else { 0 };
        let points = (target.kind.points() + bonus) * score.multiplier();
        score.count(points);
        score.skip_hits += u32::from(skips > 0);
        (
            path,
            vec![Event::Hit {
                by,
                target,
                points,
                skips,
            }],
        )
    }

    fn mark(&mut self, by: Shooter, target: Option<Target>, at: Vec3) -> Vec<Event> {
        let clock = self.clock;
        if self.shots(by) >= STEADY_SHOTS {
            return Vec::new();
        }
        let own = |target: Target| self.plates[target.slot].owners.contains(&by);
        if target.is_some_and(|target| !own(target)) {
            return vec![Event::WrongPlate { by }];
        }
        let score = self.score(by);
        // Not `Score::count`, because Steady has no streak, and the points would show a multiplier.
        score.shots += 1;
        let event = target.map_or(Event::Missed { by }, |target| {
            let out = at.distance(target.center) / target.radius * RINGS as f32;
            let ring = RINGS - (out as u32).min(RINGS - 1);
            score.points += ring;
            score.hits += 1;
            score.bullseyes += u32::from(ring == RINGS);
            Event::Marked { by, ring }
        });
        self.last_shot = clock;
        vec![event]
    }

    fn appear(&mut self) -> Option<Target> {
        let kind = match self.dice.roll(10) {
            0..=3 => Kind::Float,
            4..=5 => Kind::Sunk,
            6..=7 => Kind::Lean,
            _ => Kind::Mirror,
        };
        let kind = if self.rules.allow(kind) {
            kind
        } else {
            Kind::Float
        };
        let free: Vec<usize> = (0..kind.slots().len())
            .filter(|slot| {
                !self
                    .targets
                    .iter()
                    .any(|t| t.kind == kind && t.slot == *slot)
            })
            .collect();
        let slot = *free.get(self.dice.roll(free.len().max(1) as u32) as usize)?;
        Some(self.place(kind, slot, self.next_at + 5.0))
    }

    fn place(&mut self, kind: Kind, slot: usize, leaves_at: f32) -> Target {
        let radius = if kind == Kind::Mirror { 0.07 } else { 0.1 };
        self.put(kind, slot, kind.slots()[slot], radius, leaves_at)
    }

    fn put(
        &mut self,
        kind: Kind,
        slot: usize,
        center: Vec3,
        radius: f32,
        leaves_at: f32,
    ) -> Target {
        let id = self.next_id;
        self.next_id += 1;
        let target = Target {
            id,
            kind,
            center,
            radius,
            slot,
            leaves_at,
        };
        self.targets.push(target);
        target
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use expect_test::expect;

    use super::*;
    use crate::window::DESIGN_EYE;

    const ALL: Rules = Rules {
        reflections: true,
        leaning: true,
    };
    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const TWO: Shooter = Shooter::Tracker([2; 6]);

    fn floating(id: u32, slot: usize) -> Target {
        let center = Kind::Float.slots()[slot];
        Target {
            id,
            kind: Kind::Float,
            center,
            radius: 0.1,
            slot,
            leaves_at: 9.0,
        }
    }

    /// Glass point that shows `target` to a player at `eye`, directly or in the reflection.
    fn aim(eye: Vec3, target: Target) -> Vec3 {
        let mut seen = target.center;
        if target.kind == Kind::Mirror {
            seen.y = 2.0 * optics::WATER_Y - seen.y;
        }
        let dir = seen - eye;
        eye + dir * (eye.z / -dir.z)
    }

    /// Plays 12 s, shooting each target half a second after it appears.
    fn play(seed: u32, eye: Vec3) -> String {
        let mut round = Round::new(Mode::Skim, seed, ALL);
        let mut pending: Vec<(f32, Target)> = Vec::new();
        let mut log = String::new();
        while round.clock < 12.0 {
            let mut events = round.advance(1.0 / 60.0);
            if let Some(due) = pending.iter().position(|(at, _)| *at <= round.clock) {
                let (_, target) = pending.remove(due);
                events.extend(round.shoot(ONE, eye, aim(eye, target)).1);
            }
            for event in events {
                let _ = match event {
                    Event::Started => writeln!(log, "{:5.2} start", round.clock),
                    Event::Appeared(t) => {
                        pending.push((round.clock + 0.5, t));
                        writeln!(log, "{:5.2} {:?} {} appears", round.clock, t.kind, t.id)
                    }
                    Event::Left(t) => {
                        writeln!(log, "{:5.2} {:?} {} leaves", round.clock, t.kind, t.id)
                    }
                    Event::Hit {
                        target: t,
                        points,
                        skips,
                        ..
                    } => {
                        writeln!(
                            log,
                            "{:5.2} hit {:?} {}, {skips} skips, +{points}",
                            round.clock, t.kind, t.id
                        )
                    }
                    Event::Missed { .. } => writeln!(log, "{:5.2} miss", round.clock),
                    Event::WrongPlate { .. } => writeln!(log, "{:5.2} wrong plate", round.clock),
                    Event::Marked { ring, .. } => writeln!(log, "{:5.2} ring {ring}", round.clock),
                    Event::Finished => writeln!(log, "{:5.2} finished", round.clock),
                };
            }
        }
        let score = *round.score(ONE);
        let _ = writeln!(
            log,
            "score {}, accuracy {}%",
            score.points,
            score.accuracy()
        );
        log
    }

    #[test]
    fn a_player_who_stands_still_cannot_hit_lean_targets() {
        expect![[r#"
             0.02 start
             0.02 Float 0 appears
             0.52 hit Float 0, 0 skips, +100
             1.62 Lean 1 appears
             2.13 miss
             3.18 Lean 2 appears
             3.70 miss
             4.73 Float 3 appears
             5.23 hit Float 3, 0 skips, +100
             6.27 Float 4 appears
             6.60 Lean 1 leaves
             6.77 hit Float 4, 0 skips, +100
             7.77 Float 5 appears
             8.18 Lean 2 leaves
             8.28 hit Float 5, 0 skips, +100
             9.25 Float 6 appears
             9.77 hit Float 6, 0 skips, +200
            10.72 Mirror 7 appears
            11.23 hit Mirror 7, 1 skips, +800
            score 1400, accuracy 75%
        "#]]
        .assert_eq(&play(7, DESIGN_EYE));
    }

    #[test]
    fn a_player_who_leans_hits_lean_targets() {
        expect![[r#"
             0.02 start
             0.02 Float 0 appears
             0.52 hit Float 0, 0 skips, +100
             1.62 Lean 1 appears
             2.13 hit Lean 1, 0 skips, +200
             3.18 Lean 2 appears
             3.70 hit Lean 2, 0 skips, +200
             4.73 Float 3 appears
             5.23 hit Float 3, 0 skips, +200
             6.27 Float 4 appears
             6.77 miss
             7.77 Float 5 appears
             8.28 hit Float 5, 0 skips, +100
             9.25 Float 6 appears
             9.77 hit Float 6, 0 skips, +100
            10.72 Mirror 7 appears
            11.23 hit Mirror 7, 1 skips, +400
            11.27 Float 4 leaves
            score 1300, accuracy 87%
        "#]]
        .assert_eq(&play(7, DESIGN_EYE + Vec3::X * 0.32));
    }

    #[test]
    fn mirror_targets_are_hidden_from_a_direct_shot() {
        for &center in Kind::Mirror.slots() {
            let dir = center - DESIGN_EYE;
            let glass = DESIGN_EYE + dir * (DESIGN_EYE.z / -dir.z);
            let mut round = Round::new(Mode::Skim, 1, ALL);
            round.clock = 1.0;
            round.targets.push(Target {
                id: 0,
                kind: Kind::Mirror,
                center,
                radius: 0.07,
                slot: 0,
                leaves_at: 9.0,
            });
            let direct = round.clone().shoot(ONE, DESIGN_EYE, glass).1;
            assert_eq!(direct, [Event::Missed { by: ONE }]);
            let target = round.targets[0];
            let (path, events) = round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, target));
            assert!(
                matches!(
                    events[..],
                    [Event::Hit {
                        points: 400,
                        skips: 1,
                        ..
                    }]
                ),
                "{path:?}"
            );
        }
    }

    #[test]
    fn targets_nobody_could_see_never_appear() {
        let mut round = Round::new(
            Mode::Skim,
            3,
            Rules {
                reflections: false,
                leaning: false,
            },
        );
        while !round.finished() {
            for event in round.advance(0.1) {
                if let Event::Appeared(target) = event {
                    assert!(
                        matches!(target.kind, Kind::Float | Kind::Sunk),
                        "{target:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_player_joining_takes_lean_targets_away_until_they_leave() {
        let mut round = Round::new(Mode::Skim, 1, ALL);
        round.clock = 1.0;
        round.next_at = 1.5;
        let center = Kind::Lean.slots()[0];
        let lean = Target {
            id: 0,
            kind: Kind::Lean,
            center,
            radius: 0.1,
            slot: 0,
            leaves_at: 9.0,
        };
        round.targets.push(lean);
        assert!(round.advance(0.1).is_empty());
        round.rules.leaning = false;
        assert_eq!(round.advance(0.1), [Event::Left(lean)]);
        let mut lean_seen = |leaning, until: f32| {
            round.rules.leaning = leaning;
            let mut seen = false;
            while round.clock < until {
                seen |= round
                    .advance(0.1)
                    .iter()
                    .any(|event| matches!(event, Event::Appeared(t) if t.kind == Kind::Lean));
            }
            seen
        };
        assert!(!lean_seen(false, 25.0));
        assert!(lean_seen(true, 55.0));
    }

    #[test]
    fn one_player_missing_keeps_the_streak_of_another() {
        let mut round = Round::new(Mode::Skim, 1, ALL);
        round.clock = 1.0;
        round.targets = vec![floating(0, 0), floating(1, 1)];
        let [first, second] = [round.targets[0], round.targets[1]];
        round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, first));
        round.shoot(TWO, DESIGN_EYE, Vec3::new(0.0, 0.44, 0.0));
        round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, second));
        assert_eq!((round.score(ONE).streak, round.score(ONE).points), (2, 200));
        assert_eq!((round.score(TWO).shots, round.score(TWO).hits), (1, 0));
    }

    #[test]
    fn only_the_first_of_two_shots_takes_a_target() {
        let mut round = Round::new(Mode::Skim, 1, ALL);
        round.clock = 1.0;
        round.targets = vec![floating(0, 1)];
        let glass = aim(DESIGN_EYE, round.targets[0]);
        let first = round.shoot(TWO, DESIGN_EYE, glass).1;
        assert!(
            matches!(first[..], [Event::Hit { by: TWO, .. }]),
            "{first:?}"
        );
        assert_eq!(
            round.shoot(ONE, DESIGN_EYE, glass).1,
            [Event::Missed { by: ONE }]
        );
    }

    #[test]
    fn a_round_ends_once_and_clears_its_targets() {
        let mut round = Round::new(Mode::Skim, 5, ALL);
        let mut finishes = 0;
        for _ in 0..80 {
            finishes += round
                .advance(1.0)
                .iter()
                .filter(|e| **e == Event::Finished)
                .count();
        }
        assert_eq!((finishes, round.targets.len()), (1, 0));
    }

    /// Shoots `out` radii right of the center of a plate.
    fn at_plate(round: &mut Round, by: Shooter, plate: usize, out: f32) -> Option<Event> {
        let mut seen = round.targets[plate];
        seen.center.x += seen.radius * out;
        let events = round.shoot(by, DESIGN_EYE, aim(DESIGN_EYE, seen)).1;
        events.first().copied()
    }

    fn steady(players: &[Shooter]) -> Round {
        let mut round = Round::new(Mode::Steady, 1, ALL);
        assert_eq!(
            round.seat(players.to_vec(), 16.0 / 9.0, None).len(),
            players.len()
        );
        round.advance(COUNTDOWN);
        round
    }

    #[test]
    fn steady_scores_rings_and_ends_when_everyone_has_shot() {
        let mut round = steady(&[ONE, TWO]);
        for (out, points) in [(0.0, 10), (0.15, 9), (0.95, 1), (1.05, 0)] {
            let ring = match at_plate(&mut round, ONE, 0, out) {
                Some(Event::Marked { ring, .. }) => ring,
                Some(Event::Missed { .. }) => 0,
                other => panic!("{out}: {other:?}"),
            };
            assert_eq!(ring, points, "{out}");
        }
        for _ in 4..STEADY_SHOTS {
            at_plate(&mut round, ONE, 0, 0.0);
        }
        assert_eq!(at_plate(&mut round, ONE, 0, 0.0), None);
        assert_eq!((round.score(ONE).shots, round.score(ONE).points), (10, 80));
        round.advance(STEADY_PAUSE + 1.0);
        assert!(!round.finished(), "the second player has not shot");
        for _ in 0..STEADY_SHOTS {
            at_plate(&mut round, TWO, 1, 0.5);
        }
        assert!(round.winners().is_empty());
        round.advance(0.1);
        assert_eq!(round.winners(), [ONE]);
        let plates = round.targets.clone();
        let events = round.advance(STEADY_PAUSE + 0.1);
        assert_eq!(
            events,
            [
                Event::Left(plates[0]),
                Event::Left(plates[1]),
                Event::Finished
            ]
        );
        assert!(round.advance(1.0).is_empty());
    }

    #[test]
    fn steady_waits_for_a_player_who_drops_out() {
        let mut round = steady(&[ONE, TWO]);
        at_plate(&mut round, TWO, 1, 0.0);
        for _ in 0..STEADY_SHOTS {
            at_plate(&mut round, ONE, 0, 0.5);
        }
        round.seat(vec![ONE], 16.0 / 9.0, None);
        round.advance(1.0);
        assert_eq!(round.over, None);
        round.seat(vec![ONE, TWO], 16.0 / 9.0, None);
        for _ in 1..STEADY_SHOTS {
            at_plate(&mut round, TWO, 1, 0.0);
        }
        round.advance(1.0);
        assert_eq!(round.winners(), [TWO]);
    }

    #[test]
    fn someone_who_joins_an_empty_round_gets_a_plate_and_the_time_to_shoot() {
        let mut round = steady(&[]);
        round.advance(STEADY_IDLE - 1.0);
        assert!(round.plates().is_empty());
        round.seat(vec![ONE], 16.0 / 9.0, None);
        at_plate(&mut round, ONE, 0, 0.0);
        assert_eq!(round.shots(ONE), 1);
        round.advance(STEADY_IDLE - 1.0);
        assert_eq!(round.over, None);
    }

    #[test]
    fn a_player_who_drops_out_is_still_alone() {
        let mut round = steady(&[ONE]);
        round.seat(vec![TWO], 16.0 / 9.0, None);
        round.seat(vec![ONE], 16.0 / 9.0, None);
        assert_eq!(round.number(ONE), None);
        for _ in 0..STEADY_SHOTS {
            at_plate(&mut round, ONE, 0, 0.0);
        }
        round.advance(0.1);
        assert!(round.over.is_some());
        assert!(round.winners().is_empty());
    }

    #[test]
    fn a_shot_on_the_wrong_plate_costs_nothing() {
        let mut round = steady(&[ONE, TWO]);
        let wrong = at_plate(&mut round, ONE, 1, 0.0);
        assert_eq!(wrong, Some(Event::WrongPlate { by: ONE }));
        assert_eq!(round.shots(ONE), 0);
    }

    #[test]
    fn steady_ends_when_nobody_shoots() {
        let mut round = steady(&[ONE, TWO]);
        round.advance(15.0);
        at_plate(&mut round, ONE, 0, 0.0);
        round.advance(15.0);
        assert_eq!(round.closing(), None);
        round.advance(6.0);
        assert_eq!(round.closing(), Some(9.0));
        round.advance(9.0);
        assert_eq!(round.winners(), [ONE]);
        assert!(round.advance(STEADY_PAUSE).contains(&Event::Finished));
    }

    #[test]
    fn joining_moves_plates_only_during_the_countdown() {
        let mut round = Round::new(Mode::Steady, 1, ALL);
        round.seat(vec![ONE], 16.0 / 9.0, None);
        assert_eq!(round.seat(vec![ONE, TWO], 16.0 / 9.0, None).len(), 3);
        assert_eq!(round.plates().len(), 2);
        round.advance(COUNTDOWN);
        let late = Shooter::Tracker([3; 6]);
        assert!(
            round
                .seat(vec![ONE, TWO, late], 16.0 / 9.0, None)
                .is_empty()
        );
        let owners: Vec<_> = round.plates().into_iter().map(|p| p.owners).collect();
        assert_eq!(owners, [vec![ONE, late], vec![TWO]]);
        assert_eq!(round.number(late), Some(3));
        round.seat(vec![ONE, TWO], 16.0 / 9.0, None);
        assert_eq!(round.plates()[0].owners, [ONE]);
    }

    #[test]
    fn shots_during_the_countdown_do_not_count() {
        let mut round = Round::new(Mode::Skim, 5, ALL);
        assert!(round.shoot(ONE, DESIGN_EYE, Vec3::ZERO).1.is_empty());
        assert!(round.scores.is_empty());
    }
}
