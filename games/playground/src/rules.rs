//! Rules of the games. Skim is a timed round of targets, some of which can only be seen by
//! leaning or in the water's reflection. Steady is ten careful shots at one ringed plate.

use bevy::math::Vec3;
use bevy::prelude::Resource;

use crate::dice::Dice;
use crate::optics::{self, Path, Shape};
use crate::plates::{self, Plate, Sight};
use crate::players::{LATEST, Shooter};

pub(crate) const ROUND_SECONDS: f32 = 60.0;
const COUNTDOWN: f32 = 3.0;
const HITS_PER_MULTIPLIER: u32 = 3;
const MAX_MULTIPLIER: u32 = 5;
const SKIP_BONUS: u32 = 100;
/// Time to see that the round is over. Starting value.
const SKIM_PAUSE: f32 = 2.0;
pub(crate) const STEADY_SHOTS: u32 = 10;
const RINGS: u32 = 10;
/// Time to look at the plates after the last shot.
const STEADY_PAUSE: f32 = 4.0;
/// Steady has no time limit, but it must end when someone walks away.
const STEADY_IDLE: f32 = 30.0;
/// Seconds of warning before that.
const STEADY_WARNING: f32 = 10.0;
/// Most times as many targets as for one player. More would not find a place. Starting value.
const MAX_CROWD: f32 = 3.0;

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

    /// The places for one player. A group has [more](Self::slots).
    const fn alone(self) -> usize {
        match self {
            Self::Float => 4,
            _ => self.slots().len(),
        }
    }

    const fn slots(self) -> &'static [Vec3] {
        const FLOAT: [Vec3; 8] = [
            Vec3::new(0.0, -0.18, -3.4),
            Vec3::new(-0.55, 0.42, -4.6),
            Vec3::new(0.6, 0.5, -5.2),
            Vec3::new(0.05, 0.75, -6.4),
            // In front of the baffles, and between them and the pillars.
            Vec3::new(-1.1, 0.25, -2.6),
            Vec3::new(1.1, 0.25, -2.6),
            Vec3::new(-1.04, 0.29, -4.2),
            Vec3::new(1.04, 0.29, -4.2),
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

/// A target that was hit or has left. The report of a shot arrives late, and two players can shoot
/// at the same target before either sees the other's hit.
#[derive(Debug, Clone)]
struct Gone {
    target: Target,
    /// Shots fired before this time on the clock still count.
    until: f32,
    /// Each player scores it once.
    hit_by: Vec<Shooter>,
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
    /// Skim takes no more shots.
    TimeUp,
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
    /// When the round took its last shot. What was fired before that still counts.
    over: Option<f32>,
    /// Seconds since play started. Negative during the countdown.
    pub(crate) clock: f32,
    /// Scores in the order of the first shots.
    pub(crate) scores: Vec<Score>,
    targets: Vec<Target>,
    gone: Vec<Gone>,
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
            gone: Vec::new(),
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
        let pause = match self.mode {
            Mode::Skim => SKIM_PAUSE,
            Mode::Steady => STEADY_PAUSE,
        };
        self.over.is_some_and(|at| self.clock >= at + pause)
    }

    /// The time of Skim is up, and the results are about to show.
    pub(crate) fn time_up(&self) -> bool {
        self.mode == Mode::Skim && self.over.is_some()
    }

    /// Tells the round who can shoot now. Steady lays out its plates until the first shot. They then
    /// keep their size, so someone who joins later shares one.
    pub(crate) fn seat(
        &mut self,
        present: Vec<Shooter>,
        aspect: f32,
        sight: Option<Sight>,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if self.mode == Mode::Skim {
            self.present = present;
            return events;
        }
        if (self.scores.is_empty() || self.seats.is_empty()) && self.seats != present {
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
        } else if self.over.is_none() && self.clock >= ROUND_SECONDS {
            self.over = Some(ROUND_SECONDS);
            events.push(Event::TimeUp);
        }
        if self.finished() {
            events.extend(self.targets.drain(..).map(Event::Left));
            events.push(Event::Finished);
            return events;
        }
        if self.mode == Mode::Steady {
            return events;
        }
        let (clock, rules, over) = (self.clock, self.rules, self.over);
        self.gone.retain(|gone| gone.until > clock - LATEST);
        self.targets.retain(|target| {
            let stays = over.is_none() && target.leaves_at > clock && rules.allow(target.kind);
            if !stays {
                events.push(Event::Left(*target));
                self.gone.push(Gone {
                    target: *target,
                    until: target.leaves_at.min(over.unwrap_or(clock)),
                    hit_by: Vec::new(),
                });
            }
            stays
        });
        if over.is_some() {
            return events;
        }
        while self.next_at <= self.clock {
            if let Some(target) = self.appear() {
                events.push(Event::Appeared(target));
            }
            // From one every 1.6 s to one every 0.7 s, and more for a group.
            let crowd = f32::midpoint(self.present.len().max(1) as f32, 1.0);
            let wait = 1.6 - 0.9 * (self.next_at / ROUND_SECONDS);
            self.next_at += wait / crowd.min(MAX_CROWD);
        }
        events
    }

    /// `glass` is where the player aims on the screen plane, seen from `eye`. The shot was fired `ago`
    /// seconds before now.
    pub(crate) fn shoot(
        &mut self,
        by: Shooter,
        eye: Vec3,
        glass: Vec3,
        ago: f32,
    ) -> (Path, Vec<Event>) {
        let fired = self.clock - ago;
        let (path, struck) = follow(eye, glass, &self.targets);
        if fired < 0.0 || self.over.is_some_and(|over| fired >= over) {
            return (path, Vec::new());
        }
        if self.mode == Mode::Steady {
            let target = struck.map(|index| self.targets[index]);
            let events = self.mark(by, target, path.points[path.points.len() - 1]);
            return (path, events);
        }
        if let Some(index) = struck {
            let target = self.targets.remove(index);
            self.gone.push(Gone {
                target,
                until: self.clock + LATEST,
                hit_by: vec![by],
            });
            let event = self.hit(by, target, path.skips);
            return (path, vec![event]);
        }
        let counts = |gone: &&mut Gone| fired < gone.until && !gone.hit_by.contains(&by);
        let mut gone: Vec<_> = self.gone.iter_mut().filter(counts).collect();
        let targets: Vec<_> = gone.iter().map(|gone| gone.target).collect();
        let (late, struck) = follow(eye, glass, &targets);
        if let Some(index) = struck {
            gone[index].hit_by.push(by);
            let event = self.hit(by, targets[index], late.skips);
            return (late, vec![event]);
        }
        self.score(by).count(0);
        (path, vec![Event::Missed { by }])
    }

    fn hit(&mut self, by: Shooter, target: Target, skips: u32) -> Event {
        let bonus = if skips > 0 { SKIP_BONUS } else { 0 };
        let score = self.score(by);
        let points = (target.kind.points() + bonus) * score.multiplier();
        score.count(points);
        score.skip_hits += u32::from(skips > 0);
        Event::Hit {
            by,
            target,
            points,
            skips,
        }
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
        let mut free = self.free(kind);
        if free.is_empty() {
            let kinds = [Kind::Float, Kind::Sunk, Kind::Lean, Kind::Mirror];
            let allowed = kinds.into_iter().filter(|kind| self.rules.allow(*kind));
            free = allowed.flat_map(|kind| self.free(kind)).collect();
        }
        let (kind, slot) = *free.get(self.dice.roll(free.len().max(1) as u32) as usize)?;
        Some(self.place(kind, slot, self.next_at + 5.0))
    }

    /// The places of `kind` without a target. A late shot must not hit what comes after its target.
    fn free(&self, kind: Kind) -> Vec<(Kind, usize)> {
        let gone = self.gone.iter().map(|gone| &gone.target);
        let taken: Vec<_> = self.targets.iter().chain(gone).collect();
        let places = if self.present.len() > 1 {
            kind.slots().len()
        } else {
            kind.alone()
        };
        (0..places)
            .filter(|slot| !taken.iter().any(|t| t.kind == kind && t.slot == *slot))
            .map(|slot| (kind, slot))
            .collect()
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

/// The path of a shot among `targets` and the obstacles, and the index of the target that it hits.
fn follow(eye: Vec3, glass: Vec3, targets: &[Target]) -> (Path, Option<usize>) {
    let solids = targets.iter().map(|target| {
        let &Target { center, radius, .. } = target;
        match target.kind {
            Kind::Plate => Shape::Disc { center, radius },
            _ => Shape::Sphere { center, radius },
        }
    });
    let obstacles = PILLARS.iter().chain(&BAFFLES);
    let obstacles = obstacles.map(|&(center, half)| Shape::Block { center, half });
    let shapes: Vec<Shape> = solids.chain(obstacles).collect();
    let path = optics::trace(glass, glass - eye, &shapes);
    let struck = path.hit.filter(|index| *index < targets.len());
    (path, struck)
}

#[cfg(test)]
mod tests;
