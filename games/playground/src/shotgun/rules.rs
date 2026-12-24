//! Rules of the shotgun game: the loads, the flight of every pellet and a round. Lengths are in
//! meters and the board stands at x = 0, y = 0, the center of the screen.

use bevy::math::{Vec2, Vec3};
use bevy::prelude::Resource;

use crate::players::Shooter;
use crate::range::{FLOOR, INCH, YARD};
use crate::rules::Score;

const GRAVITY: f32 = 9.806_65;
/// ICAO standard atmosphere at sea level: density in kg/m³ and speed of sound in m/s.
const AIR: f32 = 1.225;
const SOUND: f32 = 340.3;
/// Seconds per integration step.
const STEP: f32 = 5e-4;
/// Seconds after which a pellet counts as fallen short.
const LONGEST: f32 = 3.0;
/// Meters between the recorded points of a path.
pub(super) const PATH_STEP: f32 = 1.5;
/// Drag coefficient of a smooth sphere against Mach number, the GS table:
/// <https://github.com/o-murphy/py-ballisticcalc/blob/master/py_ballisticcalc/drag_tables.py>
const DRAG: [(f32, f32); 29] = [
    (0.0, 0.4662),
    (0.1, 0.4717),
    (0.2, 0.4772),
    (0.3, 0.4827),
    (0.4, 0.4882),
    (0.45, 0.4920),
    (0.5, 0.4970),
    (0.55, 0.5080),
    (0.6, 0.5260),
    (0.65, 0.5590),
    (0.7, 0.5920),
    (0.75, 0.6258),
    (0.8, 0.6610),
    (0.85, 0.6985),
    (0.9, 0.7370),
    (0.95, 0.7757),
    (1.0, 0.8140),
    (1.05, 0.8512),
    (1.1, 0.8870),
    (1.15, 0.9210),
    (1.2, 0.9510),
    (1.25, 0.9740),
    (1.3, 0.9910),
    (1.35, 0.9990),
    (1.4, 1.0030),
    (1.45, 1.0060),
    (1.5, 1.0080),
    (1.6, 1.0090),
    (2.0, 1.0010),
];

/// Radius of the printed circle, the 30 inch circle that patterns are counted in.
pub(crate) const TARGET: f32 = 15.0 * INCH;
pub(crate) const STAGES: usize = 4;
/// Shells each player fires at each distance.
pub(crate) const SHELLS: u8 = 2;
/// Seconds before a target takes shots.
const READY: f32 = 1.5;
/// Seconds the last patterns stay before the next target.
const HOLD: f32 = 5.0;
/// Seconds without a shot after which a started target is over, and the part of them shown.
const IDLE: f32 = 20.0;
const WARNING: f32 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Load {
    Buckshot,
    Birdshot,
    Slug,
}

pub(crate) struct Shell {
    pub(crate) pellets: u32,
    /// Meters.
    pub(crate) diameter: f32,
    /// Kilograms of one pellet.
    mass: f32,
    /// Meters per second.
    speed: f32,
    /// Factor on the drag of a sphere.
    form: f32,
    /// Standard deviation of a pellet's angle from the bore, in radians on each axis.
    spread: f32,
    /// Nearest and farthest yards of the target in each stage.
    bands: [(u8, u8); STAGES],
}

/// A sphere of lead at 11.35 g/cm³.
const fn lead(diameter: f32) -> f32 {
    11_350.0 * std::f32::consts::FRAC_PI_6 * diameter * diameter * diameter
}

// 9 pellets of 00 buck (0.33 in) at 1325 fps: <https://www.federalpremium.com/shotshell/power-shok-buckshot/11-F127+0015.html>
// Pellet diameters: <https://saami.org/wp-content/uploads/2025/09/ANSI-SAAMI-Z299.2-Shotshell-2019-Approved-2025-09-23.pdf>
// Spread is assumed: a cylinder bore, 40% in 30 in at 40 yd: <https://www.sportsmans.com/shotgun-choke-chart>
const BUCKSHOT: Shell = Shell {
    pellets: 9,
    diameter: 0.33 * INCH,
    mass: lead(0.33 * INCH),
    speed: 1325.0 * 0.3048,
    form: 1.0,
    spread: 0.0103,
    bands: [(15, 20), (30, 35), (48, 55), (70, 80)],
};

// 394 pellets of #7.5 (0.095 in) at 1200 fps: <https://www.federalpremium.com/shotshell/top-gun/11-TG12+7.5.html>
// Spread is assumed: a modified choke, 60% in 30 in at 40 yd: <https://www.sportsmans.com/shotgun-choke-chart>
const BIRDSHOT: Shell = Shell {
    pellets: 394,
    diameter: 0.095 * INCH,
    mass: lead(0.095 * INCH),
    speed: 1200.0 * 0.3048,
    form: 1.0,
    spread: 0.0077,
    bands: [(12, 16), (22, 28), (35, 42), (52, 60)],
};

// One 438 grain slug at 1610 fps: <https://www.federalpremium.com/shotshell/power-shok-rifled-slug/11-F127+RS.html>
// Its drag factor is fitted to that page's velocities to 125 yd. The bore-sized diameter and the
// spread are assumed.
const SLUG: Shell = Shell {
    pellets: 1,
    diameter: 0.729 * INCH,
    mass: 438.0 * 64.798_91e-6,
    speed: 1610.0 * 0.3048,
    form: 0.7,
    spread: 0.001,
    bands: [(25, 35), (50, 65), (85, 100), (130, 150)],
};

impl Shell {
    /// Drag per kilogram, before the drag coefficient. `form` scales the drag of a sphere.
    pub(super) fn pull(&self, form: f32) -> f32 {
        let area = std::f32::consts::FRAC_PI_4 * self.diameter * self.diameter;
        0.5 * AIR * area * form / self.mass
    }

    pub(super) fn launch(&self, dir: Vec3) -> Vec3 {
        dir.normalize() * self.speed
    }

    /// The direction of one pellet from a bore that points along `dir`.
    pub(super) fn scatter(&self, dir: Vec3, random: &mut Random) -> Vec3 {
        let (right, up) = across(dir);
        // A normal deviation on two axes.
        let off = self.spread * (-2.0 * (1.0 - random.unit()).ln()).sqrt();
        let turn = Vec2::from_angle(random.unit() * std::f32::consts::TAU) * off;
        dir + right * turn.x + up * turn.y
    }
}

/// The directions to the right and up, seen along `dir`.
pub(super) fn across(dir: Vec3) -> (Vec3, Vec3) {
    let right = dir.cross(Vec3::Y).normalize();
    (right, right.cross(dir))
}

#[derive(Debug, Clone)]
pub(super) struct Random(u32);

impl Random {
    pub(super) const fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9) | 1)
    }

    /// A number from 0 up to 1.
    pub(super) fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }

    pub(super) fn shuffle<T>(&mut self, items: &mut [T]) {
        for last in (1..items.len()).rev() {
            let other = (self.unit() * (last + 1) as f32) as usize;
            items.swap(last, other);
        }
    }
}

impl Load {
    pub(crate) const ALL: [Self; 3] = [Self::Buckshot, Self::Birdshot, Self::Slug];

    pub(crate) const fn shell(self) -> &'static Shell {
        match self {
            Self::Buckshot => &BUCKSHOT,
            Self::Birdshot => &BIRDSHOT,
            Self::Slug => &SLUG,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Buckshot => "Buckshot",
            Self::Birdshot => "Birdshot",
            Self::Slug => "Slug",
        }
    }

    pub(crate) const fn summary(self) -> &'static str {
        match self {
            Self::Buckshot => "9 large pellets. Count every one, and hold over the far targets.",
            Self::Birdshot => "394 small pellets. They spread wide, slow down fast and drop.",
            Self::Slug => "One heavy slug. No spread to help you, out to long range.",
        }
    }

    pub(crate) fn yards(self) -> (u8, u8) {
        let bands = self.shell().bands;
        (bands[0].0, bands[STAGES - 1].1)
    }
}

/// The end of a pellet's flight.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Arrival {
    pub(crate) at: Vec3,
    /// Meters per second.
    pub(crate) speed: f32,
    /// False if it met the ground before the target.
    pub(crate) reached: bool,
}

fn drag_coefficient(mach: f32) -> f32 {
    let above = DRAG.partition_point(|(at, _)| *at < mach);
    let (a, low) = DRAG[above.saturating_sub(1)];
    let (b, high) = DRAG[above.min(DRAG.len() - 1)];
    if b > a {
        low + (high - low) * (mach - a) / (b - a)
    } else {
        high
    }
}

/// Position and velocity of a pellet `seconds` later, by the midpoint method.
pub(super) fn step(pull: f32, at: Vec3, velocity: Vec3, seconds: f32) -> (Vec3, Vec3) {
    let accelerate = |velocity: Vec3| {
        let speed = velocity.length();
        Vec3::NEG_Y * GRAVITY - velocity * (pull * drag_coefficient(speed / SOUND) * speed)
    };
    let middle = velocity + accelerate(velocity) * (seconds / 2.0);
    (
        at + middle * seconds,
        velocity + accelerate(middle) * seconds,
    )
}

/// Flies one pellet from `from` along `dir` until it is `downrange` meters away. `form` scales the drag of
/// a sphere, and 0 is a vacuum. Appends its path to `path`.
pub(crate) fn fly(
    shell: &Shell,
    form: f32,
    from: Vec3,
    dir: Vec3,
    downrange: f32,
    path: &mut Vec<Vec3>,
) -> Arrival {
    let pull = shell.pull(form);
    let end = from.z - downrange;
    let (mut at, mut velocity) = (from, shell.launch(dir));
    let mut recorded = from.z;
    let mut time = 0.0;
    path.push(from);
    loop {
        let (next, faster) = step(pull, at, velocity, STEP);
        time += STEP;
        // The part of the step before the board or the ground.
        let board = (at.z - end) / (at.z - next.z);
        let ground = (at.y - FLOOR) / (at.y - next.y);
        let landed = next.y <= FLOOR && (next.z > end || ground < board);
        let stopped = time >= LONGEST || next.z >= at.z;
        if next.z <= end || landed || stopped {
            let part = if landed { ground } else { board };
            let part = if stopped { 1.0 } else { part.clamp(0.0, 1.0) };
            let at = at.lerp(next, part);
            path.push(at);
            return Arrival {
                at,
                speed: velocity.lerp(faster, part).length(),
                reached: !landed && !stopped,
            };
        }
        (at, velocity) = (next, faster);
        if recorded - at.z >= PATH_STEP {
            recorded = at.z;
            path.push(at);
        }
    }
}

/// What one shell did at the target.
#[derive(Debug, Clone)]
pub(crate) struct Pattern {
    pub(crate) by: Shooter,
    pub(crate) yards: u8,
    /// Where the muzzle was.
    pub(crate) from: Vec3,
    /// The point of aim on the board.
    pub(crate) aim: Vec2,
    /// Every pellet that reached the board's distance, on the board or past its edges.
    pub(crate) holes: Vec<Vec2>,
    /// The path of every pellet.
    pub(crate) paths: Vec<Vec<Vec3>>,
    /// The path of a pellet that leaves the bore straight.
    pub(crate) straight: Vec<Vec3>,
    pub(crate) on_target: u32,
    /// The widest distance between two pellets, in inches. Needs at least two.
    pub(crate) width: Option<f32>,
    /// Inches below the point of aim of a pellet that leaves the bore straight.
    /// `None` if it met the ground on the way.
    pub(crate) drop: Option<f32>,
    /// Feet per second of that pellet at the target.
    pub(crate) speed: f32,
    /// Pellets that met the ground on the way.
    pub(crate) short: u32,
}

impl Pattern {
    /// The middle of the pellets that arrived.
    pub(crate) fn center(&self) -> Option<Vec2> {
        let sum: Vec2 = self.holes.iter().sum();
        (!self.holes.is_empty()).then(|| sum / self.holes.len() as f32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Phase {
    /// The target takes shots at a time on the clock.
    Ready(f32),
    Open,
    /// The patterns stay until a time on the clock.
    Shown(f32),
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    /// The next target stands.
    Next,
    Finished,
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct Round {
    pub(crate) load: Load,
    pub(crate) scores: Vec<Score>,
    /// Yards of the target in each stage.
    stages: [u8; STAGES],
    pub(crate) stage: usize,
    pub(crate) phase: Phase,
    clock: f32,
    last_shot: f32,
    /// Shells fired at this target.
    fired: Vec<(Shooter, u8)>,
    /// Everyone who has been present, in the order they joined.
    players: Vec<Shooter>,
    random: Random,
}

impl Round {
    pub(crate) fn new(load: Load, seed: u32) -> Self {
        let mut round = Self {
            load,
            scores: Vec::new(),
            stages: [0; STAGES],
            stage: 0,
            phase: Phase::Ready(READY),
            clock: 0.0,
            last_shot: 0.0,
            fired: Vec::new(),
            players: Vec::new(),
            random: Random::new(seed),
        };
        round.stages = load
            .shell()
            .bands
            .map(|(near, far)| near + (round.random.unit() * f32::from(far - near + 1)) as u8);
        // In any order, so that each distance has to be judged.
        round.random.shuffle(&mut round.stages);
        round
    }

    pub(crate) fn yards(&self) -> u8 {
        self.stages[self.stage]
    }

    /// Meters from the muzzle to the target.
    pub(crate) fn distance(&self) -> f32 {
        f32::from(self.yards()) * YARD
    }

    pub(crate) fn left(&self, shooter: Shooter) -> u8 {
        let fired = self.fired.iter().find(|(player, _)| *player == shooter);
        SHELLS - fired.map_or(0, |(_, fired)| *fired)
    }

    /// The number a player has on their marks, if there are several players.
    pub(crate) fn number(&self, shooter: Shooter) -> Option<usize> {
        let index = self.players.iter().position(|player| *player == shooter)?;
        (self.players.len() > 1).then_some(index + 1)
    }

    /// Seconds until the target is over because nobody shoots, once that is close.
    pub(crate) fn closing(&self) -> Option<f32> {
        let left = self.last_shot + IDLE - self.clock;
        (self.phase == Phase::Open && !self.fired.is_empty() && left <= WARNING)
            .then_some(left.max(0.0))
    }

    /// Moves the clock. `present` is everyone who can shoot now.
    pub(crate) fn advance(&mut self, seconds: f32, present: &[Shooter]) -> Option<Event> {
        self.clock += seconds;
        for player in present {
            if !self.players.contains(player) {
                self.players.push(*player);
            }
        }
        match self.phase {
            Phase::Ready(at) if self.clock >= at => self.phase = Phase::Open,
            Phase::Open => {
                let spent =
                    !present.is_empty() && present.iter().all(|player| self.left(*player) == 0);
                let idle = !self.fired.is_empty() && self.clock >= self.last_shot + IDLE;
                if spent || idle {
                    self.phase = Phase::Shown(self.clock + HOLD);
                }
            }
            Phase::Shown(until) if self.clock >= until => {
                if self.stage + 1 == STAGES {
                    self.phase = Phase::Over;
                    return Some(Event::Finished);
                }
                self.stage += 1;
                self.fired.clear();
                self.phase = Phase::Ready(self.clock + READY);
                return Some(Event::Next);
            }
            _ => {}
        }
        None
    }

    /// Fires a shell from `from` along `dir`. Nothing happens while the target takes no shots or
    /// once the player's shells are spent.
    pub(crate) fn shoot(&mut self, by: Shooter, from: Vec3, dir: Vec3) -> Option<Pattern> {
        if self.phase != Phase::Open || self.left(by) == 0 || dir.z >= 0.0 {
            return None;
        }
        match self.fired.iter_mut().find(|(player, _)| *player == by) {
            Some((_, fired)) => *fired += 1,
            None => self.fired.push((by, 1)),
        }
        self.last_shot = self.clock;

        let shell = self.load.shell();
        let downrange = self.distance();
        let dir = dir.normalize();
        let aim = (from + dir * (downrange / -dir.z)).truncate();
        let mut path = Vec::new();
        let straight = fly(shell, shell.form, from, dir, downrange, &mut path);
        let mut pattern = Pattern {
            by,
            yards: self.yards(),
            from,
            aim,
            holes: Vec::with_capacity(shell.pellets as usize),
            paths: Vec::with_capacity(shell.pellets as usize),
            straight: path,
            on_target: 0,
            width: None,
            drop: straight.reached.then_some((aim.y - straight.at.y) / INCH),
            speed: straight.speed / 0.3048,
            short: 0,
        };
        for _ in 0..shell.pellets {
            let mut path = Vec::new();
            let dir = shell.scatter(dir, &mut self.random);
            let arrival = fly(shell, shell.form, from, dir, downrange, &mut path);
            pattern.paths.push(path);
            if !arrival.reached {
                pattern.short += 1;
                continue;
            }
            let hole = arrival.at.truncate();
            pattern.on_target += u32::from(hole.length() <= TARGET);
            pattern.holes.push(hole);
        }
        let holes = &pattern.holes;
        let pairs = holes
            .iter()
            .enumerate()
            .flat_map(|(i, a)| holes[i + 1..].iter().map(move |b| a.distance_squared(*b)));
        pattern.width = pairs
            .max_by(f32::total_cmp)
            .map(|square| square.sqrt() / INCH);

        let score = Score::of(&mut self.scores, by);
        score.shots += 1;
        score.hits += u32::from(pattern.on_target > 0);
        score.points += pattern.on_target;
        Some(pattern)
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use expect_test::expect;

    use super::*;

    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const EYE: Vec3 = Vec3::new(0.0, 0.0, 3.0);

    fn straight(load: Load, yards: f32) -> Arrival {
        let shell = load.shell();
        let downrange = yards * YARD;
        fly(
            shell,
            shell.form,
            EYE,
            Vec3::NEG_Z,
            downrange,
            &mut Vec::new(),
        )
    }

    /// A shot at the center of the target in stage 0.
    fn shot(load: Load, yards: u8) -> Pattern {
        let mut round = Round::new(load, 7);
        round.stages = [yards; STAGES];
        round.advance(READY, &[ONE]);
        round.shoot(ONE, EYE, Vec3::NEG_Z).expect("open")
    }

    #[test]
    fn without_air_a_pellet_drops_as_the_closed_form_says() {
        let shell = Load::Buckshot.shell();
        for downrange in [10.0, 50.0] {
            let end = fly(shell, 0.0, EYE, Vec3::NEG_Z, downrange, &mut Vec::new());
            let time = downrange / shell.speed;
            let want = -GRAVITY * time * time / 2.0;
            assert!((end.at.y - want).abs() < 1e-3, "{downrange}: {}", end.at.y);
        }
    }

    #[test]
    fn birdshot_is_slower_and_lower_than_buckshot() {
        for yards in [15.0, 30.0, 50.0] {
            let (small, large) = (
                straight(Load::Birdshot, yards),
                straight(Load::Buckshot, yards),
            );
            assert!(small.speed < large.speed, "{yards} yd");
            assert!(small.at.y < large.at.y, "{yards} yd");
        }
    }

    #[test]
    fn a_pattern_grows_wider_with_distance() {
        for load in [Load::Buckshot, Load::Birdshot] {
            let widths = [15, 30, 50].map(|yards| shot(load, yards).width.expect("pellets"));
            assert!(widths.is_sorted(), "{load:?}: {widths:?}");
        }
    }

    #[test]
    fn every_load_reaches_its_farthest_target() {
        for load in Load::ALL {
            let far = load.yards().1;
            assert!(straight(load, f32::from(far)).reached, "{load:?} {far} yd");
        }
        assert!(!straight(Load::Birdshot, 250.0).reached);
    }

    #[test]
    fn a_shot_into_the_ground_has_no_drop() {
        let mut round = Round::new(Load::Buckshot, 7);
        round.stages = [50; STAGES];
        round.advance(READY, &[ONE]);
        let pattern = round.shoot(ONE, EYE, Vec3::new(0.0, -0.1, -1.0));
        let pattern = pattern.expect("open");
        assert_eq!((pattern.drop, pattern.on_target), (None, 0));
        assert!(pattern.short > 0);
    }

    #[test]
    fn a_round_is_recorded() {
        let mut round = Round::new(Load::Buckshot, 7);
        let mut log = String::new();
        while round.phase != Phase::Over {
            if let Some(pattern) = round.shoot(ONE, EYE, Vec3::NEG_Z) {
                let _ = writeln!(
                    log,
                    "{:5.1} {} yd: {} on target, {:.0} in wide, {:.1} in drop",
                    round.clock,
                    pattern.yards,
                    pattern.on_target,
                    pattern.width.unwrap_or_default(),
                    pattern.drop.unwrap_or_default(),
                );
            }
            if round.advance(0.5, &[ONE]) == Some(Event::Finished) {
                let score = round.scores[0];
                let _ = writeln!(log, "{} pellets from {} shells", score.points, score.shots);
            }
        }
        expect![[r#"
              1.5 31 yd: 5 on target, 51 in wide, 1.1 in drop
              2.0 31 yd: 5 on target, 43 in wide, 1.1 in drop
              9.0 52 yd: 1 on target, 70 in wide, 3.5 in drop
              9.5 52 yd: 4 on target, 58 in wide, 3.5 in drop
             16.5 20 yd: 7 on target, 34 in wide, 0.4 in drop
             17.0 20 yd: 8 on target, 29 in wide, 0.4 in drop
             24.0 72 yd: 2 on target, 94 in wide, 7.5 in drop
             24.5 72 yd: 1 on target, 80 in wide, 7.5 in drop
            33 pellets from 8 shells
        "#]]
        .assert_eq(&log);
    }
}
