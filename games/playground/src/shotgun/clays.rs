//! Rules of sporting clays: how the clays fly, which pellets meet them, and a round. Lengths are in
//! meters, in the same space as the scene.

use bevy::math::{Vec2, Vec3};
use bevy::prelude::Resource;

use super::roster::Roster;
use super::rules::{Load, PATH_STEP, STEP, across, step};
use crate::dice::Dice;
use crate::players::Shooter;
use crate::range::FLOOR;
use crate::rules::Score;

/// Radius of a standard clay, 108 mm wide: <https://www.rrandgc.com/sporting-clays-faqs>
pub(crate) const DISC: f32 = 0.054;
/// Half the height of a clay. Assumed.
pub(crate) const THICK: f32 = 0.014;
/// Meters per second squared. A spinning clay glides, so it falls slower than a pellet. Assumed.
// shortcut: clays have no drag and a constant lift, replace when a measured flight is available.
const FALL: f32 = 7.0;
/// Height of a trap's arm above the ground.
const ARM: f32 = 0.45;
/// Least height of a flight above the ground.
const LOWEST: f32 = 1.8;
/// Meters per second of a rabbit.
const ROLL: f32 = 7.0;
/// Least seconds a rabbit takes, which a small screen would shorten too much.
const CROSSING: f32 = 1.5;

/// Each stand throws one clay, and then a pair.
pub(crate) const CLAYS: usize = Flight::ALL.len() * 3;
const THROWS: usize = Flight::ALL.len() * 2;
/// Seconds before the traps of the next throw show, from there to the throw, between the clays of
/// a pair, and that the last shot stays.
const PAUSE: f32 = 0.5;
pub(crate) const CALL: f32 = 2.0;
const GAP: f32 = 0.6;
const HOLD: f32 = 2.5;
/// Seconds after which a pellet no longer counts.
const LONGEST: f32 = 0.6;
/// Meters the shot flies on behind the farthest clay.
const BEYOND: f32 = 4.0;
/// Most pellet paths kept for one shell.
const PATHS: usize = 9;
const FOOT: f32 = 0.3048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flight {
    Crosser,
    Quartering,
    Incomer,
    Teal,
    Rabbit,
}

impl Flight {
    const ALL: [Self; 5] = [
        Self::Crosser,
        Self::Quartering,
        Self::Incomer,
        Self::Teal,
        Self::Rabbit,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Crosser => "Crosser",
            Self::Quartering => "Going away",
            Self::Incomer => "Incoming",
            Self::Teal => "Straight up",
            Self::Rabbit => "Rabbit",
        }
    }

    /// Where it starts and lands, each as a part of half the view's width and meters from the eye,
    /// and its highest point as a part of half the view's height, below the labels.
    const fn course(self) -> ([(f32, f32); 2], f32) {
        match self {
            Self::Crosser => ([(-0.85, 36.0), (0.85, 36.0)], 0.55),
            Self::Quartering => ([(-0.7, 22.0), (0.75, 44.0)], 0.6),
            Self::Incomer => ([(-0.55, 46.0), (0.7, 24.0)], 0.6),
            Self::Teal => ([(-0.35, 30.0), (-0.1, 32.0)], 0.58),
            Self::Rabbit => ([(-0.85, 32.0), (0.85, 32.0)], 0.0),
        }
    }
}

/// What the player sees of the field, through a screen at z = 0 with its center at the origin.
#[derive(Debug, Clone, Copy)]
pub(crate) struct View {
    pub(crate) eye: Vec3,
    /// Half the size of the screen.
    pub(crate) half: Vec2,
}

impl View {
    /// The point at `part` of the way from the middle of the screen to its edges, seen `away`
    /// meters from the eye.
    fn point(&self, part: Vec2, away: f32) -> Vec3 {
        let glass = (part * self.half).extend(0.0);
        self.eye + (glass - self.eye) * (away / self.eye.z)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Clay {
    pub(crate) flight: Flight,
    pub(crate) start: Vec3,
    velocity: Vec3,
    fall: f32,
    /// Time on the clock it is thrown.
    pub(crate) thrown: f32,
    /// Seconds until it lands.
    lasts: f32,
    /// Time on the clock the first pellet meets it.
    broken: Option<f32>,
    broken_by: Vec<Shooter>,
    reported: bool,
}

impl Clay {
    /// `side` is -1 to swap left and right.
    fn new(flight: Flight, side: f32, view: &View, dice: &mut Dice) -> Self {
        let mut vary = |by: f32| 1.0 + (dice.unit() * 2.0 - 1.0) * by;
        let ([from, to], top) = flight.course();
        let near = vary(0.08);
        let [start, end] = [from, to].map(|(x, away)| {
            let part = Vec2::new(x * side * vary(0.08), 0.0);
            view.point(part, away * near)
        });
        let mut clay = Self {
            flight,
            start: start.with_y(FLOOR + DISC),
            velocity: Vec3::ZERO,
            fall: 0.0,
            thrown: 0.0,
            lasts: (start.with_y(0.0).distance(end.with_y(0.0)) / ROLL).max(CROSSING),
            broken: None,
            broken_by: Vec::new(),
            reported: false,
        };
        let across = (end - start).with_y(0.0);
        if flight != Flight::Rabbit {
            clay.start.y = FLOOR + ARM;
            clay.fall = FALL;
            let away = f32::midpoint(from.1, to.1) * near;
            let highest = view.point(Vec2::new(0.0, top * vary(0.08)), away).y;
            let highest = highest.max(FLOOR + LOWEST);
            clay.velocity.y = (2.0 * FALL * (highest - clay.start.y)).sqrt();
            clay.lasts = clay.velocity.y / FALL + (2.0 * (highest - FLOOR) / FALL).sqrt();
        }
        clay.velocity += across / clay.lasts;
        clay
    }

    fn place(&self, clock: f32) -> Vec3 {
        let t = clock - self.thrown;
        self.start + self.velocity * t + Vec3::NEG_Y * (self.fall * t * t / 2.0)
    }

    /// Where it is, while it is whole and in the air.
    pub(crate) fn at(&self, clock: f32) -> Option<Vec3> {
        let flying = clock >= self.thrown && !self.landed(clock);
        let whole = self.broken.is_none_or(|broken| clock < broken);
        (flying && whole).then(|| self.place(clock))
    }

    /// Where it is now, or where it broke.
    pub(crate) fn last_place(&self, clock: f32) -> Vec3 {
        self.place(self.broken.map_or(clock, |broken| clock.min(broken)))
    }

    pub(crate) fn landed(&self, clock: f32) -> bool {
        clock > self.thrown + self.lasts
    }

    pub(crate) fn velocity(&self, clock: f32) -> Vec3 {
        self.velocity + Vec3::NEG_Y * (self.fall * (clock - self.thrown))
    }

    /// The axis it spins around. A clay in the air shows part of its top, and a rabbit rolls on
    /// its edge.
    pub(crate) fn axis(&self) -> Vec3 {
        if self.flight == Flight::Rabbit {
            Vec3::Z
        } else {
            Vec3::new(0.0, 1.0, 1.0).normalize()
        }
    }

    fn gone(&self, clock: f32) -> bool {
        clock >= self.thrown && self.at(clock).is_none()
    }

    /// Whether a pellet that moves from `a` to `b`, seen from the clay, touches it.
    fn meets(&self, a: Vec3, b: Vec3, radius: f32) -> bool {
        // Farther away than any pellet moves in a step.
        if a.length_squared() > 1.0 {
            return false;
        }
        let axis = self.axis();
        // The clay as a sphere of radius 1.
        let [a, b] = [a, b].map(|v| {
            let along = v.dot(axis);
            (v - axis * along) / (DISC + radius) + axis * (along / (THICK + radius))
        });
        let leg = b - a;
        let part = (-a.dot(leg) / leg.length_squared()).clamp(0.0, 1.0);
        (a + leg * part).length_squared() <= 1.0
    }
}

/// A pellet as it passes a clay.
#[derive(Debug, Clone, Copy)]
struct Pass {
    /// Right and up from the clay.
    offset: Vec2,
    /// Since the shot.
    seconds: f32,
    touched: bool,
}

/// What one shell did at the clay it came closest to. Offsets are right and up from the clay, as
/// the shooter sees it.
#[derive(Debug, Clone)]
pub(crate) struct Lead {
    pub(crate) by: Shooter,
    /// Pellets that met the clay.
    pub(crate) pellets: u32,
    /// Where each pellet passed.
    pub(crate) passed: Vec<Vec2>,
    /// Where a pellet that leaves the bore straight passed.
    pub(crate) middle: Vec2,
    /// How far the clay moved while the shot was on its way.
    pub(crate) moved: Vec2,
    /// Meters from the muzzle to the clay, and seconds the shot took.
    pub(crate) distance: f32,
    pub(crate) seconds: f32,
}

impl Lead {
    /// Meters the shot passed ahead of the clay. Negative is behind.
    pub(crate) fn ahead(&self) -> f32 {
        self.middle.dot(self.moved.normalize_or_zero())
    }

    /// The lead that was needed and the lead that was given, in feet.
    pub(crate) fn feet(&self) -> (f32, f32) {
        let needed = self.moved.length();
        // Adding zero turns a rounded -0 into 0.
        let feet = |meters: f32| (meters / FOOT * 10.0).round() / 10.0 + 0.0;
        (feet(needed), feet(needed + self.ahead()))
    }

    /// What to change, in a few words.
    pub(crate) fn verdict(&self) -> String {
        if self.pellets > 0 {
            return "Broken".into();
        }
        let ahead = self.ahead();
        let rest = self.middle - self.moved.normalize_or_zero() * ahead;
        let beside = if rest.x.abs() > rest.y.abs() {
            (rest.x, "right", "left")
        } else {
            (rest.y, "high", "low")
        };
        let parts: Vec<String> = [(ahead, "ahead", "behind"), beside]
            .into_iter()
            .filter(|(by, ..)| by.abs() >= 0.5 * FOOT)
            .map(|(by, more, less)| {
                let word = if by > 0.0 { more } else { less };
                format!("{:.1} ft {word}", by.abs() / FOOT)
            })
            .collect();
        if parts.is_empty() {
            return "Just missed".into();
        }
        parts.join(", ")
    }
}

/// A shell that was fired.
#[derive(Debug, Clone)]
pub(crate) struct Fired {
    /// `None` if the shot never came as far as a clay.
    pub(crate) lead: Option<Lead>,
    /// The paths of some pellets, the straight one first.
    pub(crate) paths: Vec<Vec<Vec3>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Phase {
    /// Until a time on the clock.
    Pause(f32),
    /// The traps show. The clays fly at a time on the clock.
    Called(f32),
    Flying,
    /// The last shot stays until a time on the clock.
    Shown(f32),
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    Called,
    Thrown(usize),
    Broke(usize),
    Finished,
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct Clays {
    pub(crate) roster: Roster,
    stands: [Flight; Flight::ALL.len()],
    /// How many times clays were thrown before.
    throw: usize,
    pub(crate) phase: Phase,
    pub(crate) clock: f32,
    /// The clays of this throw.
    pub(crate) targets: Vec<Clay>,
    dice: Dice,
}

impl Clays {
    pub(crate) fn new(seed: u32) -> Self {
        let mut dice = Dice::new(seed);
        let mut stands = Flight::ALL;
        dice.shuffle(&mut stands);
        Self {
            roster: Roster::default(),
            stands,
            throw: 0,
            phase: Phase::Pause(PAUSE),
            clock: 0.0,
            targets: Vec::new(),
            dice,
        }
    }

    pub(crate) fn flight(&self) -> Flight {
        self.stands[self.throw / 2]
    }

    /// The number of the stand and what it throws.
    pub(crate) fn place(&self) -> String {
        let thrown = if self.throw.is_multiple_of(2) {
            "one clay"
        } else {
            "a pair"
        };
        let stand = self.throw / 2 + 1;
        format!("Stand {stand} of {}, {thrown}", self.stands.len())
    }

    /// Moves the clock. `present` is everyone who can shoot now.
    pub(crate) fn advance(&mut self, seconds: f32, view: &View, present: &[Shooter]) -> Vec<Event> {
        let before = self.clock;
        self.clock += seconds;
        self.roster.join(present);
        let mut events = Vec::new();
        match self.phase {
            Phase::Pause(until) if self.clock >= until => {
                let flight = self.flight();
                let side = if self.dice.unit() < 0.5 { -1.0 } else { 1.0 };
                let sides = if self.throw.is_multiple_of(2) {
                    &[side][..]
                } else {
                    &[side, -side]
                };
                self.targets = sides
                    .iter()
                    .map(|side| Clay::new(flight, *side, view, &mut self.dice))
                    .collect();
                let at = self.clock + CALL;
                for (index, clay) in self.targets.iter_mut().enumerate() {
                    clay.thrown = at + GAP * index as f32;
                }
                self.roster.reload();
                self.phase = Phase::Called(at);
                events.push(Event::Called);
            }
            Phase::Called(at) if self.clock >= at => self.phase = Phase::Flying,
            Phase::Shown(until) if self.clock >= until => {
                if self.throw + 1 == THROWS {
                    self.phase = Phase::Over;
                    return vec![Event::Finished];
                }
                self.throw += 1;
                self.phase = Phase::Pause(self.clock + PAUSE);
            }
            _ => {}
        }
        // A shot that was fired in time can break a clay just after the last one has landed.
        if matches!(self.phase, Phase::Flying | Phase::Shown(_)) {
            for (index, clay) in self.targets.iter_mut().enumerate() {
                if clay.thrown > before && clay.thrown <= self.clock {
                    events.push(Event::Thrown(index));
                }
                if !clay.reported && clay.broken.is_some_and(|at| at <= self.clock) {
                    clay.reported = true;
                    events.push(Event::Broke(index));
                }
            }
            let gone = self.targets.iter().all(|clay| clay.gone(self.clock));
            if gone && self.phase == Phase::Flying {
                self.phase = Phase::Shown(self.clock + HOLD);
            }
        }
        events
    }

    /// Fires a shell from `from` along `dir`, `ago` seconds before now. Nothing happens while no
    /// clay is in the air, or once the player's shells are spent.
    pub(crate) fn shoot(&mut self, by: Shooter, from: Vec3, dir: Vec3, ago: f32) -> Option<Fired> {
        let clock = self.clock - ago;
        let flying: Vec<usize> = (0..self.targets.len())
            .filter(|index| self.targets[*index].at(clock).is_some())
            .collect();
        if flying.is_empty() || self.roster.left(by) == 0 || dir.z >= 0.0 {
            return None;
        }
        self.roster.fire(by);

        let shell = Load::Birdshot.shell();
        let dir = dir.normalize();
        let clays: Vec<&Clay> = flying.iter().map(|index| &self.targets[*index]).collect();
        let mut paths = vec![Vec::new()];
        let straight = track(&clays, clock, from, dir, dir, paths.last_mut());
        let mut pellets: Vec<Vec<Pass>> = vec![Vec::new(); clays.len()];
        for pellet in 0..shell.pellets {
            let keep = pellet % shell.pellets.div_ceil(PATHS as u32) == 0;
            if keep {
                paths.push(Vec::new());
            }
            let path = paths.last_mut().filter(|_| keep);
            let own = shell.scatter(dir, &mut self.dice);
            let passes = track(&clays, clock, from, own, dir, path);
            for (list, pass) in pellets.iter_mut().zip(passes) {
                list.extend(pass);
            }
        }

        let (right, up) = across(dir);
        let mut leads = Vec::new();
        for ((clay, passed), straight) in clays.iter().zip(&pellets).zip(straight) {
            let Some(straight) = straight else { continue };
            let met = clay.place(clock + straight.seconds);
            let moved = met - clay.place(clock);
            leads.push(Lead {
                by,
                pellets: passed.iter().filter(|pass| pass.touched).count() as u32,
                passed: passed.iter().map(|pass| pass.offset).collect(),
                middle: straight.offset,
                moved: Vec2::new(moved.dot(right), moved.dot(up)),
                distance: met.distance(from),
                seconds: straight.seconds,
            });
        }
        let lead = leads.into_iter().min_by(|a, b| {
            let rank = |lead: &Lead| (lead.pellets == 0, lead.middle.length());
            let ((a_missed, a), (b_missed, b)) = (rank(a), rank(b));
            a_missed.cmp(&b_missed).then(a.total_cmp(&b))
        });

        let score = Score::of(&mut self.roster.scores, by);
        score.shots += 1;
        let mut broke = 0;
        for (index, passed) in flying.into_iter().zip(&pellets) {
            let touched = passed.iter().filter(|pass| pass.touched);
            let Some(first) = touched
                .map(|pass| clock + pass.seconds)
                .min_by(f32::total_cmp)
            else {
                continue;
            };
            let clay = &mut self.targets[index];
            clay.broken = Some(clay.broken.map_or(first, |at| at.min(first)));
            // Two shots on their way at once can both meet the clay, and then both players score.
            if !clay.broken_by.contains(&by) {
                clay.broken_by.push(by);
                broke += 1;
            }
        }
        score.points += broke;
        score.hits += u32::from(broke > 0);
        score.streak = if broke > 0 { score.streak + 1 } else { 0 };
        score.best_streak = score.best_streak.max(score.streak);
        Some(Fired { lead, paths })
    }
}

/// Flies one pellet past `clays` while they move, and gives how it passed each one. `bore` is the
/// direction the offsets are seen along. The ground stops a pellet from touching a clay, but not from
/// passing one, so that a shot into the dirt in front of a rabbit still has a lead.
fn track(
    clays: &[&Clay],
    fired: f32,
    from: Vec3,
    dir: Vec3,
    bore: Vec3,
    mut path: Option<&mut Vec<Vec3>>,
) -> Vec<Option<Pass>> {
    let shell = Load::Birdshot.shell();
    let pull = shell.pull(1.0);
    let (right, up) = across(bore);
    let mut passes: Vec<Option<Pass>> = vec![None; clays.len()];
    let mut touched = vec![false; clays.len()];
    let (mut at, mut velocity) = (from, shell.launch(dir));
    let mut seconds = 0.0;
    let mut recorded = from;
    let mut end = f32::INFINITY;
    if let Some(path) = &mut path {
        path.push(from);
    }
    while seconds < LONGEST && at.distance_squared(from) < end {
        let (next, faster) = step(pull, at, velocity);
        for (index, clay) in clays.iter().enumerate() {
            let a = at - clay.place(fired + seconds);
            let b = next - clay.place(fired + seconds + STEP);
            touched[index] |= at.y > FLOOR && clay.meets(a, b, shell.diameter / 2.0);
            let (before, after) = (a.dot(bore), b.dot(bore));
            if before < 0.0 && after >= 0.0 {
                let part = before / (before - after);
                let off = a.lerp(b, part);
                passes[index] = Some(Pass {
                    offset: Vec2::new(off.dot(right), off.dot(up)),
                    seconds: seconds + STEP * part,
                    touched: false,
                });
            }
        }
        (at, velocity) = (next, faster);
        seconds += STEP;
        if end.is_infinite() && passes.iter().all(Option::is_some) {
            end = (at.distance(from) + BEYOND).powi(2);
        }
        if let Some(path) = &mut path
            && at.y > FLOOR
            && at.distance_squared(recorded) >= PATH_STEP * PATH_STEP
        {
            recorded = at;
            path.push(at);
        }
    }
    for (pass, touched) in passes.iter_mut().zip(touched) {
        if let Some(pass) = pass {
            pass.touched = touched;
        }
    }
    passes
}

#[cfg(test)]
impl Clays {
    /// A round with one clay in the air, `seconds` after the throw.
    pub(super) fn thrown(flight: Flight, view: &View, seconds: f32, seed: u32) -> Self {
        let mut round = Self::new(seed);
        round.stands = [flight; 5];
        while round.phase != Phase::Flying {
            round.advance(0.01, view, &[Shooter::Mouse]);
        }
        round.advance(seconds, view, &[Shooter::Mouse]);
        round
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use expect_test::expect;

    use super::*;

    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const TWO: Shooter = Shooter::Tracker([2; 6]);
    const VIEW: View = View {
        eye: Vec3::new(0.0, 0.06, 3.0),
        half: Vec2::new(0.6, 0.3375),
    };

    fn thrown(flight: Flight, seconds: f32, seed: u32) -> Clays {
        Clays::thrown(flight, &VIEW, seconds, seed)
    }

    fn at_clay(round: &Clays, index: usize) -> Vec3 {
        round.targets[index].at(round.clock).expect("in the air") - VIEW.eye
    }

    /// The direction that puts the middle of the shot on a clay.
    fn led(round: &Clays) -> Vec3 {
        let mut dir = at_clay(round, 0);
        for _ in 0..4 {
            let shot = round.clone().shoot(ONE, VIEW.eye, dir, 0.0);
            let lead = shot.and_then(|shot| shot.lead).expect("passed the clay");
            let (right, up) = across(dir.normalize());
            dir = dir.normalize() * lead.distance - right * lead.middle.x - up * lead.middle.y;
        }
        dir
    }

    /// How many of 20 first shots break a clay.
    fn breaks(flight: Flight, aim: impl Fn(&Clays) -> Vec3) -> usize {
        (0..20)
            .filter(|seed| {
                let mut round = thrown(flight, 0.7, *seed);
                let dir = aim(&round);
                let shot = round.shoot(ONE, VIEW.eye, dir, 0.0).expect("in the air");
                shot.lead.is_some_and(|lead| lead.pellets > 0)
            })
            .count()
    }

    #[test]
    fn a_clay_that_crosses_needs_a_lead() {
        for flight in [Flight::Crosser, Flight::Rabbit] {
            let (straight, ahead) = (
                breaks(flight, |round| at_clay(round, 0)),
                breaks(flight, led),
            );
            assert!(straight <= 5, "{flight:?}: {straight} of 20 without a lead");
            assert!(ahead >= 17, "{flight:?}: {ahead} of 20 with a lead");
        }
    }

    #[test]
    fn every_flight_can_be_broken() {
        for flight in Flight::ALL {
            let ahead = breaks(flight, led);
            assert!(ahead >= 16, "{flight:?}: {ahead} of 20");
        }
    }

    #[test]
    fn a_shot_straight_at_a_crosser_is_behind_it() {
        let mut round = thrown(Flight::Crosser, 0.7, 3);
        let dir = at_clay(&round, 0);
        let lead = round
            .shoot(ONE, VIEW.eye, dir, 0.0)
            .and_then(|shot| shot.lead);
        let lead = lead.expect("passed the clay");
        let (needed, given) = lead.feet();
        assert!(lead.verdict().contains("behind"), "{}", lead.verdict());
        assert!(needed > 1.5 && given.abs() < 0.5, "{needed} {given}");
    }

    #[test]
    fn a_late_report_is_scored_where_the_clay_was() {
        let mut round = thrown(Flight::Crosser, 0.7, 3);
        let dir = led(&round);
        round.advance(0.1, &VIEW, &[ONE]);
        let offset = |round: &Clays, ago| {
            let shot = round.clone().shoot(ONE, VIEW.eye, dir, ago);
            shot.and_then(|shot| shot.lead)
                .expect("passed")
                .middle
                .length()
        };
        assert!(offset(&round, 0.1) < 0.02, "{}", offset(&round, 0.1));
        assert!(offset(&round, 0.0) > 0.4, "{}", offset(&round, 0.0));
    }

    #[test]
    fn every_clay_stays_on_the_screen_long_enough_to_shoot() {
        let near = View {
            eye: Vec3::new(0.0, 0.1, 2.5),
            half: Vec2::new(0.3, 0.17),
        };
        let wide = View {
            eye: Vec3::new(0.3, 0.2, 3.0),
            half: Vec2::new(1.5, 0.84),
        };
        for view in [VIEW, near, wide] {
            for flight in Flight::ALL {
                for seed in 0..20 {
                    let clay = Clay::new(flight, 1.0, &view, &mut Dice::new(seed));
                    let shown = (0..400_u16).map(|i| f32::from(i) * 0.01).filter(|t| {
                        clay.at(*t).is_some_and(|at| {
                            let glass =
                                view.eye + (at - view.eye) * (view.eye.z / (view.eye.z - at.z));
                            glass.truncate().abs().cmple(view.half).all()
                        })
                    });
                    let seconds = shown.count() as f32 * 0.01;
                    assert!(
                        (0.9..=4.5).contains(&seconds),
                        "{flight:?} {view:?}: {seconds} s"
                    );
                }
            }
        }
    }

    #[test]
    fn two_shots_in_the_air_at_once_both_score() {
        let mut round = thrown(Flight::Crosser, 0.7, 3);
        let dir = led(&round);
        for by in [ONE, TWO] {
            let shot = round.shoot(by, VIEW.eye, dir, 0.0).expect("in the air");
            assert!(shot.lead.is_some_and(|lead| lead.pellets > 0));
        }
        assert_eq!(
            round
                .roster
                .scores
                .iter()
                .map(|s| s.points)
                .collect::<Vec<_>>(),
            [1, 1]
        );
        assert_eq!(round.advance(0.3, &VIEW, &[ONE, TWO]), [Event::Broke(0)]);
        assert!(
            round.shoot(ONE, VIEW.eye, dir, 0.0).is_none(),
            "it is broken"
        );
    }

    #[test]
    fn a_clay_breaks_even_if_the_shot_arrives_after_it_has_landed() {
        let mut round = thrown(Flight::Rabbit, 0.5, 3);
        let left = round.targets[0].thrown + round.targets[0].lasts - round.clock;
        round.advance(left - 0.01, &VIEW, &[ONE]);
        let dir = led(&round);
        let shot = round.shoot(ONE, VIEW.eye, dir, 0.0).expect("in the air");
        assert!(shot.lead.is_some_and(|lead| lead.pellets > 0));
        assert_eq!(round.advance(0.02, &VIEW, &[ONE]), []);
        assert!(matches!(round.phase, Phase::Shown(_)));
        assert_eq!(round.advance(0.3, &VIEW, &[ONE]), [Event::Broke(0)]);
    }

    #[test]
    fn a_round_is_recorded() {
        let mut round = Clays::new(7);
        let mut log = String::new();
        let mut fire_at = f32::INFINITY;
        while round.phase != Phase::Over {
            for event in round.advance(0.05, &VIEW, &[ONE]) {
                match event {
                    Event::Called => {
                        let _ = writeln!(
                            log,
                            "{:5.1} {}: {}",
                            round.clock,
                            round.place(),
                            round.flight().name()
                        );
                    }
                    Event::Thrown(0) => fire_at = round.clock + 0.8,
                    Event::Broke(clay) => {
                        let _ = writeln!(log, "{:5.1} clay {clay} broke", round.clock);
                    }
                    _ => {}
                }
            }
            if round.clock < fire_at {
                continue;
            }
            fire_at += 0.4;
            let Some(index) =
                (0..round.targets.len()).find(|i| round.targets[*i].at(round.clock).is_some())
            else {
                continue;
            };
            // Leads half of the clays.
            let dir = if index == 0 {
                led(&round)
            } else {
                at_clay(&round, index)
            };
            if let Some(lead) = round
                .shoot(ONE, VIEW.eye, dir, 0.0)
                .and_then(|shot| shot.lead)
            {
                let (needed, given) = lead.feet();
                let _ = writeln!(
                    log,
                    "{:5.1}   {:.0} m, lead {given:.1} of {needed:.1} ft: {}, {} pellets",
                    round.clock,
                    lead.distance,
                    lead.verdict(),
                    lead.pellets,
                );
            }
        }
        let score = round.roster.scores[0];
        let _ = writeln!(
            log,
            "{} of {CLAYS} clays with {} shells",
            score.points, score.shots
        );
        expect![[r#"
              0.5 Stand 1 of 5, one clay: Going away
              3.4   34 m, lead 2.1 of 2.1 ft: Broken, 6 pellets
              3.5 clay 0 broke
              6.6 Stand 1 of 5, a pair: Going away
              9.4   33 m, lead 2.1 of 2.1 ft: Broken, 5 pellets
              9.5 clay 0 broke
              9.8   29 m, lead 0.0 of 2.0 ft: 2.0 ft behind, 0 pellets
             13.9 Stand 2 of 5, one clay: Straight up
             16.8   31 m, lead 0.5 of 0.5 ft: Broken, 7 pellets
             16.9 clay 0 broke
             20.0 Stand 2 of 5, a pair: Straight up
             22.9   31 m, lead 0.6 of 0.6 ft: Broken, 9 pellets
             23.0 clay 0 broke
             23.3   32 m, lead -0.1 of 0.5 ft: Broken, 3 pellets
             23.4 clay 1 broke
             26.5 Stand 3 of 5, one clay: Incoming
             29.4   31 m, lead 1.8 of 1.8 ft: Broken, 10 pellets
             29.6 clay 0 broke
             32.7 Stand 3 of 5, a pair: Incoming
             35.6   35 m, lead 2.2 of 2.2 ft: Broken, 5 pellets
             35.7 clay 0 broke
             36.0   34 m, lead -0.1 of 1.8 ft: Broken, 1 pellets
             36.1 clay 1 broke
             39.2 Stand 4 of 5, one clay: Rabbit
             42.1   31 m, lead 2.8 of 2.8 ft: Broken, 5 pellets
             42.3 clay 0 broke
             45.4 Stand 4 of 5, a pair: Rabbit
             48.3   34 m, lead 3.3 of 3.3 ft: Broken, 11 pellets
             48.4 clay 0 broke
             48.7   33 m, lead 0.0 of 3.1 ft: 3.1 ft behind, 0 pellets
             52.6 Stand 5 of 5, one clay: Crosser
             55.5   35 m, lead 3.0 of 3.0 ft: Broken, 6 pellets
             55.7 clay 0 broke
             58.8 Stand 5 of 5, a pair: Crosser
             61.7   37 m, lead 3.7 of 3.7 ft: Broken, 5 pellets
             61.9 clay 0 broke
             62.1   35 m, lead 0.0 of 3.1 ft: 3.1 ft behind, 0 pellets
            12 of 15 clays with 15 shells
        "#]]
        .assert_eq(&log);
    }
}
