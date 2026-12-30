//! Rules of sporting clays: how the clays fly, which pellets meet them, and a round. Lengths are in
//! meters, in the same space as the scene.

use bevy::math::{Vec2, Vec3};
use bevy::prelude::Resource;

use super::rules::{Load, PATH_STEP, STEP, across, step};
use super::shells::Shells;
use crate::dice::Dice;
use crate::players::Shooter;
use crate::range::{FLOOR, FOOT};
use crate::roster::Roster;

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
    pub(crate) shells: Shells,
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
            shells: Shells::default(),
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
                self.shells.reload();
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
        if flying.is_empty() || self.shells.left(by) == 0 || dir.z >= 0.0 {
            return None;
        }
        self.shells.fire(by);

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
        self.roster.score(by).count(broke);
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
mod tests;
