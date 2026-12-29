//! Rules of a run through the dungeon or the sewer: rooms with creatures, a prize after each room, a
//! choice of doors, and an enemy behind the last one that is stronger than the others.

use std::cmp::Ordering;
use std::f32::consts::PI;

use bevy::math::{Vec3, Vec3Swizzles};
use bevy::prelude::Resource;

use super::group::Group;
use super::rules::Fight;
use super::{FLOOR, sewer};
use crate::dice::Dice;
use crate::players::Shooter;
use crate::rules::Score;
use crate::window::{DESIGN_EYE, WIDTH};

/// Rooms before the last one.
pub(crate) const ROOMS: usize = 4;
/// Attacks that players can be warned of at once.
pub(crate) const THREATS: usize = 2;
/// Shots do not count in this time, because one of them opened the game.
const GRACE: f32 = 1.0;
/// Seconds between the warning of an attack and its arrival, at the normal pace.
const WARNING: f32 = 1.6;
/// Seconds between two attacks in the first room at the normal pace, and how much shorter they are in each room after.
const REST: f32 = 2.2;
const HURRY: f32 = 0.35;
/// Seconds of an attack that was stopped: the step back, and the whole pause.
const RECOIL: f32 = 0.4;
const REEL: f32 = 0.9;
const RECOIL_SPEED: f32 = 1.6;
/// Seconds in which the pedestals rise, and in which they sink again.
const RISE: f32 = 1.2;
const SINK: f32 = 0.7;
/// Seconds of the way into the next room: the door opens, and then the room comes closer.
const OPEN: f32 = 0.8;
const GLIDE: f32 = 2.4;
const FADE: f32 = 0.5;
/// Seconds in which a worm sinks, after which it moves elsewhere, and in which the water there
/// ripples before it rises.
const SUNK: f32 = 0.7;
const DIVE: f32 = 0.8;
pub(crate) const RIPPLE: f32 = 1.0;
/// Meters that a worm is below the surface when nothing of it shows.
const DEPTH: f32 = 1.9;
/// Seconds after which a prize or a door is chosen for a group that has walked away.
const IDLE: f32 = 30.0;
/// Seconds to look at the end of a run.
const PAUSE: f32 = 2.5;
/// Points for a barrel, a crate, or a pot.
const SCRAP: u32 = 10;
/// Creatures in a room, not counting the slimes that a slime splits into.
const CROWD: usize = 12;
/// Worms in a tunnel. A worm that dives needs a free place to rise.
const WORMS: usize = 4;
/// The eye, above the floor.
const EYE: Vec3 = Vec3::new(0.0, DESIGN_EYE.y - FLOOR, DESIGN_EYE.z);

/// Width of the view for each meter from the eye, to one side.
const SIGHT: f32 = WIDTH / 2.0 / DESIGN_EYE.z;
/// The ways that creatures walk, as shares of half the screen. They all lead to the eye, so a
/// creature stays at its place on the screen.
const LANES: [f32; 7] = [-0.72, -0.48, -0.24, 0.0, 0.24, 0.48, 0.72];
/// Distances from the glass at which creatures wait, in meters.
const HOMES: [f32; 2] = [7.0, 10.4];
/// The same for spiders. Closer to the glass, the ceiling is behind the hearts and the scores.
const WEBS: [f32; 2] = [10.2, 11.2];
const CHEST: f32 = 7.6;
/// The far columns stand on a pair of lanes, which stay empty.
pub(crate) const COLUMN: f32 = 9.0;
const COLUMNS: [f32; 2] = [1.06, 2.1];
/// Between the middle of a column and the middle of a creature.
const CLEARANCE: f32 = 0.8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    Dungeon,
    Sewer,
}

impl Site {
    /// The name of its kit, and the start of the name of its background sound.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Dungeon => "dungeon",
            Self::Sewer => "sewer",
        }
    }

    const fn room(self) -> &'static str {
        match self {
            Self::Dungeon => "room",
            Self::Sewer => "tunnel",
        }
    }
}

/// The way that a creature takes to the players.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Path {
    /// Straight to the eye, at this share of half the screen.
    Lane(f32),
    /// Along a walkway of the sewer. A rat with a den comes out of a pipe or a passage first.
    Ledge { x: f32, den: Option<Vec3> },
    /// On the bricks of the sewer, at this angle.
    Arch(f32),
    /// Up out of the water.
    Water(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Spider,
    Bat,
    Slime,
    /// One half of a slime.
    Slimelet,
    Skeleton,
    Mimic,
    /// Holds treasure, and looks like a mimic.
    Chest,
    Rat,
    Roach,
    Worm,
    /// The last enemy of the sewer.
    Giant,
}

/// The attack of a creature: its clip, the length of it, and the moment at which it arrives.
struct Attack {
    clip: &'static str,
    seconds: f32,
    hit: f32,
    /// Meters that the creature leaps.
    leap: f32,
}

impl Kind {
    pub(crate) const fn file(self) -> &'static str {
        match self {
            Self::Spider => "spider",
            Self::Bat => "bat",
            Self::Slime | Self::Slimelet => "slime",
            Self::Skeleton => "skeleton",
            Self::Mimic | Self::Chest => "chest",
            Self::Rat => "rat",
            Self::Roach => "roach",
            Self::Worm | Self::Giant => "worm",
        }
    }

    pub(crate) const fn scale(self) -> f32 {
        match self {
            Self::Slimelet => 0.6,
            Self::Rat => 1.6,
            Self::Roach | Self::Giant => 1.8,
            _ => 1.0,
        }
    }

    const fn hits(self) -> u32 {
        match self {
            Self::Bat | Self::Slimelet | Self::Rat | Self::Roach => 1,
            Self::Spider | Self::Slime => 2,
            Self::Worm => 3,
            Self::Skeleton | Self::Mimic => 4,
            // The giant gets its hits from the size of the group.
            Self::Chest | Self::Giant => 0,
        }
    }

    /// Hits that it takes with everything that comes out of it.
    const fn effort(self) -> u32 {
        match self {
            Self::Slime => 4,
            _ => self.hits(),
        }
    }

    const fn speed(self) -> f32 {
        match self {
            Self::Spider => 1.1,
            Self::Bat => 1.7,
            // Only while it is in the air.
            Self::Slime | Self::Slimelet => 1.8,
            Self::Skeleton => 0.8,
            Self::Mimic | Self::Chest => 0.9,
            Self::Rat => 2.2,
            Self::Roach => 1.4,
            Self::Worm | Self::Giant => 0.0,
        }
    }

    /// The distance from the glass at which it attacks. The floor is visible from 3.4 m.
    const fn near(self) -> f32 {
        match self {
            Self::Bat => 3.6,
            // Closer to the glass, the walls are outside the screen for a player who leans.
            Self::Roach => 6.0,
            // It attacks from where it rises.
            Self::Worm | Self::Giant => f32::INFINITY,
            _ => 4.4,
        }
    }

    const fn attack(self) -> Attack {
        let (clip, seconds, hit, leap) = match self {
            Self::Spider => ("attack", 0.92, 0.5, 0.9),
            Self::Bat => ("fly", 0.9, 0.5, 2.0),
            Self::Slime | Self::Slimelet => ("hop", 0.92, 0.57, 0.9),
            Self::Skeleton => ("attack", 1.08, 0.6, 0.6),
            Self::Mimic | Self::Chest => ("bite", 0.92, 0.45, 0.8),
            Self::Rat => ("run", 0.9, 0.5, 1.8),
            Self::Roach => ("run", 0.9, 0.5, 1.6),
            Self::Worm | Self::Giant => ("attack", 1.0, 0.58, 0.0),
        };
        Attack {
            clip,
            seconds,
            hit,
            leap,
        }
    }

    const fn waking(self) -> f32 {
        match self {
            Self::Spider => 0.6,
            Self::Mimic => 0.79,
            Self::Worm | Self::Giant => 0.92,
            _ => 0.0,
        }
    }

    /// Rises from the water, and dives to change its place.
    pub(crate) const fn swims(self) -> bool {
        matches!(self, Self::Worm | Self::Giant)
    }

    /// The sound with which it warns of an attack.
    pub(crate) const fn call(self) -> &'static str {
        match self {
            Self::Spider => "spider_hiss",
            Self::Bat => "bat_chirp",
            Self::Slime | Self::Slimelet => "slime_hop",
            Self::Skeleton => "bones_step",
            Self::Mimic | Self::Chest => "mimic_wake",
            Self::Rat => "rat_squeak",
            Self::Roach => "roach_steps",
            Self::Worm | Self::Giant => "worm_attack",
        }
    }

    /// Runs or flies with a clip that is shorter than its attack.
    const fn hurries(self) -> bool {
        matches!(self, Self::Bat | Self::Rat | Self::Roach)
    }

    const fn dying(self) -> f32 {
        match self {
            Self::Spider => 1.08,
            Self::Bat => 0.71,
            Self::Slime | Self::Slimelet => 0.79,
            Self::Skeleton | Self::Roach => 1.0,
            Self::Mimic | Self::Chest | Self::Rat => 0.92,
            Self::Worm | Self::Giant => 1.29,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Dormant,
    /// A worm that stirs the water above it.
    Rippling,
    Waking,
    Coming,
    /// Waits for its turn to attack.
    Ready,
    Threatening,
    Striking,
    Reeling,
    /// A worm on its way to another place.
    Diving,
    Dying,
    /// Only a chest does this.
    Opened,
}

#[derive(Debug, Clone)]
pub(crate) struct Creature {
    pub(crate) kind: Kind,
    pub(crate) act: Act,
    /// Counts the acts, because one can follow itself.
    pub(crate) turn: u32,
    since: f32,
    hits: u32,
    path: Path,
    /// The share of the way out of its den.
    out: f32,
    home: f32,
    away: f32,
    /// Seconds after which it wakes by itself.
    wakes: f32,
    struck: bool,
    /// Another creature stands in its way.
    held: bool,
    /// Seconds between the warning of its attack and the arrival.
    warning: f32,
    /// Hits that stop its attack.
    guard: u32,
}

impl Creature {
    const fn new(kind: Kind, path: Path, home: f32) -> Self {
        let hides = matches!(path, Path::Ledge { den: Some(_), .. });
        Self {
            kind,
            act: Act::Dormant,
            turn: 0,
            since: 0.0,
            hits: kind.hits(),
            path,
            out: if hides { 0.0 } else { 1.0 },
            home,
            away: home,
            wakes: f32::INFINITY,
            struck: false,
            held: false,
            warning: WARNING,
            guard: 1,
        }
    }

    const fn begin(&mut self, act: Act) {
        self.act = act;
        self.turn += 1;
        self.since = 0.0;
        self.struck = false;
        self.held = false;
    }

    /// The clip, the seconds at its start that are left out, and whether it repeats.
    pub(crate) const fn clip(&self) -> (&'static str, f32, bool) {
        let rests = match self.kind {
            Kind::Bat => ("fly", 0.0, true),
            // The end of this clip holds its mouth open.
            Kind::Mimic => ("wake", 0.75, false),
            Kind::Chest => ("closed", 0.0, false),
            _ => ("idle", 0.0, true),
        };
        match (self.act, self.kind) {
            (Act::Dormant, Kind::Mimic) => ("closed", 0.0, false),
            (Act::Waking, Kind::Mimic) => ("wake", 0.0, false),
            (Act::Opened, _) => ("open", 0.0, false),
            (Act::Dying, _) => ("die", 0.0, false),
            (Act::Striking, _) => (self.kind.attack().clip, 0.0, self.kind.hurries()),
            (Act::Waking, Kind::Worm | Kind::Giant) => ("rise", 0.0, false),
            (Act::Waking | Act::Coming, Kind::Rat | Kind::Roach) if !self.held => {
                ("run", 0.0, true)
            }
            (Act::Coming, Kind::Spider | Kind::Skeleton) => ("walk", 0.0, true),
            (Act::Coming, Kind::Slime | Kind::Slimelet) => ("hop", 0.0, true),
            (Act::Coming, Kind::Mimic) => ("bite", 0.0, true),
            _ => rests,
        }
    }

    pub(crate) const fn alive(&self) -> bool {
        !matches!(self.act, Act::Dying | Act::Opened) && !matches!(self.kind, Kind::Chest)
    }

    /// It is under water, where no shot and no beam reaches it.
    pub(crate) fn hidden(&self) -> bool {
        let sunk = self.act == Act::Diving && self.since >= SUNK;
        self.kind.swims() && (matches!(self.act, Act::Dormant | Act::Rippling) || sunk)
    }

    fn waking(&self) -> f32 {
        const RUN: f32 = 3.0;
        match self.path {
            Path::Ledge { den: Some(den), .. } => den.distance(self.bed()) / RUN,
            _ => self.kind.waking(),
        }
    }

    /// Its place on a walkway.
    fn bed(&self) -> Vec3 {
        match self.path {
            Path::Ledge { x, .. } => Vec3::new(x, 0.0, -self.away),
            _ => Vec3::ZERO,
        }
    }

    /// The place on the water where it rises and sinks.
    pub(crate) fn pool(&self) -> Option<Vec3> {
        match self.path {
            Path::Water(x) => Some(Vec3::new(x, sewer::WATER, -self.away)),
            _ => None,
        }
    }

    /// Hits that are left, with everything that comes out of it.
    const fn effort(&self) -> u32 {
        self.hits + self.kind.effort() - self.kind.hits()
    }

    const fn awake(&self) -> bool {
        self.alive() && !matches!(self.act, Act::Dormant)
    }

    /// It has sunk into the floor.
    pub(crate) fn gone(&self) -> bool {
        self.act == Act::Dying && self.since > self.kind.dying() + 1.5
    }

    /// The share of the time that is left to stop its attack.
    fn warning(&self) -> Option<f32> {
        let passed = match self.act {
            Act::Threatening => self.since,
            Act::Striking if !self.struck => self.warning - self.kind.attack().hit + self.since,
            _ => return None,
        };
        Some((1.0 - passed / self.warning).clamp(0.0, 1.0))
    }

    /// A shot from `ago` seconds before now can still stop its attack.
    fn stoppable(&self, ago: f32) -> bool {
        match self.act {
            Act::Threatening => true,
            Act::Striking => self.since - ago < self.kind.attack().hit,
            _ => false,
        }
    }

    /// Meters that it is ahead of its place during a leap.
    fn leap(&self) -> f32 {
        let attack = self.kind.attack();
        if self.act != Act::Striking {
            return 0.0;
        }
        let share = if self.since < attack.hit {
            (self.since / attack.hit).powi(2)
        } else {
            1.0 - (self.since - attack.hit) / (attack.seconds - attack.hit)
        };
        share.clamp(0.0, 1.0) * attack.leap
    }

    /// 1 while it hangs from the ceiling, and 0 when it has landed.
    fn perched(&self) -> f32 {
        match (self.kind, self.act) {
            (Kind::Spider, Act::Dormant) => 1.0,
            (Kind::Spider, Act::Waking) => 1.0 - (self.since / self.kind.waking()).min(1.0).powi(2),
            _ => 0.0,
        }
    }

    /// The angle between its back and the ceiling.
    pub(crate) fn roll(&self) -> f32 {
        if let Path::Arch(angle) = self.path {
            // It lands on its feet, and its clip turns it over.
            let falls = if self.act == Act::Dying {
                self.since
            } else {
                0.0
            };
            return sewer::roll(angle) * (1.0 - falls / 0.4).max(0.0);
        }
        self.perched() * PI
    }

    /// The angle that it turns to the side. 0 is straight out of the screen.
    pub(crate) fn yaw(&self) -> f32 {
        let toward = match self.path {
            Path::Ledge { den: Some(den), .. } if self.out < 1.0 => self.bed() - den,
            Path::Ledge { .. } if self.act == Act::Coming => Vec3::Z,
            Path::Arch(_) => Vec3::Z,
            _ => EYE - self.at(),
        };
        f32::atan2(toward.x, toward.z)
    }

    /// Its place on the floor, or above it. The glass is at 0, and the room is behind it.
    pub(crate) fn at(&self) -> Vec3 {
        const PERCH: f32 = 2.9;
        const HOVER: (f32, f32) = (1.35, 2.3);
        let mut at = match self.path {
            Path::Lane(side) => {
                let away = self.away - self.leap();
                let mut up = PERCH * self.perched();
                if self.kind == Kind::Bat {
                    let near = self.kind.near();
                    let far = ((self.away - near) / (self.home - near)).clamp(0.0, 1.0);
                    up = HOVER.0 + (HOVER.1 - HOVER.0) * far;
                }
                Vec3::new(side * SIGHT * (away + DESIGN_EYE.z), up, -away)
            }
            Path::Ledge { den, .. } => {
                let bed = self.bed();
                let mut at = den.map_or(bed, |den| den.lerp(bed, self.out));
                if let Some(den) = den {
                    // It drops after it has left the pipe.
                    at.y = den.y * (1.0 - ((self.out - 0.45) / 0.4).clamp(0.0, 1.0).powi(2));
                }
                self.toward_eye(at)
            }
            Path::Arch(angle) => self.toward_eye(sewer::on_arch(angle, self.away)),
            Path::Water(x) => {
                let sunk = match self.act {
                    Act::Dormant | Act::Rippling => 1.0,
                    Act::Diving => ease(self.since / SUNK),
                    _ => 0.0,
                };
                let up = sewer::WATER - sunk * DEPTH * self.kind.scale();
                Vec3::new(x, up, -self.away)
            }
        };
        if self.act == Act::Dying {
            let floor = if at.y > 0.0 { 0.1 } else { at.y };
            at.y = (at.y - 4.9 * self.since.powi(2)).max(floor);
            at.y -= 0.8 * (self.since - self.kind.dying() - 0.5).max(0.0);
        }
        at
    }

    /// Adds a leap that keeps its place on the screen.
    fn toward_eye(&self, at: Vec3) -> Vec3 {
        at + (EYE - at).normalize() * self.leap()
    }

    /// The middle of its body, above its place.
    pub(crate) const fn middle(&self) -> f32 {
        match self.kind {
            Kind::Spider | Kind::Rat => 0.2,
            Kind::Bat | Kind::Roach => 0.0,
            Kind::Slime => 0.25,
            Kind::Slimelet => 0.15,
            Kind::Skeleton | Kind::Worm => 1.1,
            Kind::Mimic | Kind::Chest => 0.35,
            Kind::Giant => 2.0,
        }
    }
}

/// What lives in a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Theme {
    Nest,
    Cellar,
    Crypt,
    Treasury,
    Warren,
    Swarm,
    Pool,
    /// The last tunnel of the sewer.
    Lair,
}

impl Theme {
    /// The rooms before the last one.
    pub(super) const fn all(site: Site) -> &'static [Self] {
        match site {
            Site::Dungeon => &[Self::Nest, Self::Cellar, Self::Crypt, Self::Treasury],
            Site::Sewer => &[Self::Warren, Self::Swarm, Self::Pool],
        }
    }

    /// The sign on the door.
    pub(crate) const fn sign(self) -> &'static str {
        match self {
            Self::Nest => "Spiders and bats",
            Self::Cellar => "Slimes and bats",
            Self::Crypt => "Skeletons and spiders",
            Self::Treasury => "Treasure and mimics",
            Self::Warren => "Rats and roaches",
            Self::Swarm => "Roaches and worms",
            Self::Pool => "Worms and rats",
            Self::Lair => "The giant worm",
        }
    }

    const fn draw(self, dice: &mut Dice) -> Kind {
        let common = dice.roll(3) > 0;
        match (self, common) {
            (Self::Nest, true) | (Self::Crypt, false) => Kind::Spider,
            (Self::Nest | Self::Cellar, false) => Kind::Bat,
            (Self::Cellar, true) => Kind::Slime,
            (Self::Crypt | Self::Treasury, _) => Kind::Skeleton,
            (Self::Warren | Self::Lair, true) | (Self::Pool, false) => Kind::Rat,
            (Self::Swarm, true) | (Self::Warren | Self::Lair, false) => Kind::Roach,
            (Self::Pool, true) | (Self::Swarm, false) => Kind::Worm,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prize {
    Heart,
    Potion,
    Key,
    Scroll,
    Coin,
    Fungus,
}

/// Hearts that a potion gives back, and points that a coin gives to every player.
const POTION: u32 = 3;
const COIN: u32 = 300;

impl Prize {
    pub(super) const ALL: [Self; 6] = [
        Self::Heart,
        Self::Potion,
        Self::Key,
        Self::Scroll,
        Self::Coin,
        Self::Fungus,
    ];

    /// The piece of a kit.
    pub(crate) const fn piece(self) -> &'static str {
        match self {
            Self::Heart => "heart",
            Self::Potion => "potion",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::Coin => "coin",
            Self::Fungus => "fungus",
        }
    }

    pub(crate) const fn sign(self) -> &'static str {
        match self {
            Self::Heart => "One more heart",
            Self::Potion => "Heals 3 hearts",
            Self::Key => "Opens a jailer lock",
            Self::Scroll => "Stronger shots",
            Self::Coin => "300 points each",
            Self::Fungus => "Wider gun light",
        }
    }

    fn helps(self, site: Site, group: &Group) -> bool {
        match self {
            Self::Heart | Self::Coin => true,
            Self::Potion => group.hearts < group.most,
            // One lock is left for the players.
            Self::Key => site == Site::Dungeon && group.keys < 2,
            Self::Fungus => site == Site::Sewer && group.light < 2,
            Self::Scroll => group.power < 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    Fighting,
    Prizes,
    Doors,
    /// Through one of the doors.
    Leaving(usize),
    Jailer,
    /// The last tunnel of the sewer is clear.
    Won,
    Lost,
    Over,
}

/// What a shot met, if it was not the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Aimed {
    Creature {
        id: usize,
        shield: bool,
    },
    Prize(usize),
    Door(usize),
    /// A barrel, a crate, or a pot, by its place in the furniture of the room.
    Prop(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Event {
    Hit {
        by: Shooter,
        id: usize,
        points: u32,
    },
    /// A shield stopped the shot.
    Clang(usize),
    Missed,
    /// The hit stopped an attack.
    Stopped {
        by: Shooter,
    },
    Killed(usize),
    /// A chest with treasure opened.
    Opened {
        by: Shooter,
        points: u32,
    },
    Broke {
        by: Shooter,
        prop: usize,
        points: u32,
    },
    /// The water stirs above a worm that is about to rise.
    Rippled(usize),
    /// A worm went through the surface, up or down.
    Splashed(usize),
    /// It is about to attack.
    Threatened(usize),
    /// An attack arrived, and the group lost a heart.
    Hurt(usize),
    Cleared,
    Took(usize),
    Chose(usize),
    Entered,
    Won,
    Lost,
    Finished,
}

/// What belongs to one room. A run replaces it as a whole, so nothing goes on into the next room.
#[derive(Debug, Clone)]
pub(crate) struct Room {
    /// Counts from 0. The last one is `ROOMS`.
    pub(crate) number: usize,
    pub(crate) theme: Theme,
    /// Time has passed in this room. Before that, the scene can still be loading.
    pub(crate) started: bool,
    /// Distance of the far columns from the middle of the room.
    pub(crate) columns: f32,
    /// The pieces of the sewer that are different in every tunnel.
    pub(super) tunnel: [sewer::Piece; 2],
    pub(crate) creatures: Vec<Creature>,
    /// The props that were shot.
    broken: Vec<usize>,
    pub(crate) prizes: Vec<Prize>,
    /// The rooms behind the doors. The jailer has no theme.
    pub(crate) doors: Vec<Option<Theme>>,
    /// Hits that the whole room takes.
    effort: u32,
    /// Seconds until the next attack.
    rest: f32,
    /// The group lost a heart here.
    hurt: bool,
}

impl Room {
    /// A room without creatures, prizes and doors, like the jailer's.
    const fn bare(number: usize, theme: Theme) -> Self {
        Self {
            number,
            theme,
            started: false,
            columns: 0.0,
            tunnel: [sewer::Piece::Straight; 2],
            creatures: Vec::new(),
            broken: Vec::new(),
            prizes: Vec::new(),
            doors: Vec::new(),
            effort: 0,
            rest: 0.0,
            hurt: false,
        }
    }

    /// `hits` is what the creatures take together.
    pub(super) fn new(site: Site, number: usize, theme: Theme, hits: u32, dice: &mut Dice) -> Self {
        let mut room = Self::bare(number, theme);
        let left = match site {
            Site::Dungeon => room.fill(hits, dice),
            Site::Sewer => room.fill_tunnel(hits, dice),
        };
        dice.shuffle(&mut room.creatures);
        let gap = 3.2 - 0.4 * number as f32;
        let sleepers = room.creatures.iter_mut();
        let sleepers = sleepers.filter(|creature| creature.kind != Kind::Chest);
        for (index, creature) in sleepers.enumerate() {
            creature.wakes = match creature.kind {
                Kind::Giant => 1.0,
                _ => 3.0 + gap * index as f32,
            };
        }
        // A large group fills the room, and then its creatures take more hits.
        let fighters = room.creatures.iter_mut();
        let mut fighters: Vec<_> = fighters.filter(|creature| creature.alive()).collect();
        let count = fighters.len();
        for extra in 0..left as usize {
            fighters[extra % count].hits += 1;
        }
        room.effort = room.creatures.iter().map(Creature::effort).sum();
        room.doors = match (number + 1).cmp(&ROOMS) {
            Ordering::Greater => Vec::new(),
            Ordering::Equal if site == Site::Sewer => vec![Some(Theme::Lair)],
            Ordering::Equal => vec![None],
            Ordering::Less => {
                let mut themes = Theme::all(site).to_vec();
                themes.retain(|other| *other != theme);
                dice.shuffle(&mut themes);
                themes.into_iter().take(2).map(Some).collect()
            }
        };
        room
    }

    /// Puts creatures into a tunnel, and returns the hits that found no place.
    fn fill_tunnel(&mut self, mut left: u32, dice: &mut Dice) -> u32 {
        self.tunnel = sewer::dig(self.theme, dice);
        if self.theme == Theme::Lair {
            let (path, home) = sewer::pools(Kind::Giant)[1];
            let mut giant = Creature::new(Kind::Giant, path, home);
            giant.hits = left;
            self.creatures.push(giant);
            left /= 3;
        }
        let mut beds = sewer::beds(self.tunnel);
        let mut cracks = sewer::cracks(self.tunnel);
        let mut pools = sewer::pools(Kind::Worm);
        for places in [&mut beds, &mut cracks, &mut pools] {
            dice.shuffle(places);
        }
        pools.truncate(WORMS);
        while left > 0 && self.creatures.len() < CROWD {
            let kind = self.theme.draw(dice);
            let place = match kind {
                Kind::Rat => beds.pop(),
                Kind::Worm => pools.pop(),
                _ => None,
            };
            // The walls have room for everyone else.
            let place = place.map(|place| (kind, place));
            let place = place.or_else(|| Some((Kind::Roach, cracks.pop()?)));
            let Some((kind, (path, home))) = place else {
                break;
            };
            self.creatures.push(Creature::new(kind, path, home));
            left = left.saturating_sub(kind.effort());
        }
        left
    }

    /// Puts creatures into a room, and returns the hits that found no place.
    fn fill(&mut self, mut left: u32, dice: &mut Dice) -> u32 {
        let theme = self.theme;
        self.columns = COLUMNS[dice.roll(2) as usize];
        let beside = |side: &f32| side.abs() * SIGHT * (COLUMN + DESIGN_EYE.z);
        let mut lanes = LANES.to_vec();
        lanes.retain(|side| (beside(side) - self.columns).abs() >= CLEARANCE);
        dice.shuffle(&mut lanes);
        if theme == Theme::Treasury {
            // Nothing else stands on the lane of a chest, because it would walk through it.
            let third = [Kind::Mimic, Kind::Chest][dice.roll(2) as usize];
            for kind in [Kind::Mimic, Kind::Chest, third] {
                let side = lanes.pop().expect("columns leave five lanes");
                self.creatures
                    .push(Creature::new(kind, Path::Lane(side), CHEST));
                left = left.saturating_sub(kind.effort());
            }
        }
        let mut places: Vec<_> = lanes
            .iter()
            .flat_map(|side| [(*side, 0), (*side, 1)])
            .collect();
        dice.shuffle(&mut places);
        while left > 0 && self.creatures.len() < CROWD {
            let kind = theme.draw(dice);
            let place = if kind == Kind::Bat {
                // Bats fly above the others.
                let lane = LANES[dice.roll(LANES.len() as u32) as usize];
                Some((lane, 8.0 + dice.roll(3) as f32))
            } else {
                let homes = if kind == Kind::Spider { WEBS } else { HOMES };
                places.pop().map(|(side, row)| (side, homes[row]))
            };
            let Some((side, home)) = place else { break };
            self.creatures
                .push(Creature::new(kind, Path::Lane(side), home));
            left = left.saturating_sub(kind.effort());
        }
        left
    }
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct Run {
    pub(crate) site: Site,
    pub(crate) stage: Stage,
    /// Seconds in this stage.
    since: f32,
    /// Seconds in this stage without a shot.
    quiet: f32,
    clock: f32,
    pub(crate) room: Room,
    pub(crate) group: Group,
    pub(crate) fight: Option<Fight>,
    dice: Dice,
}

impl Run {
    pub(crate) fn new(site: Site, seed: u32, players: usize) -> Self {
        let mut dice = Dice::new(seed);
        let themes = Theme::all(site);
        let theme = themes[dice.roll(themes.len() as u32) as usize];
        Self {
            site,
            stage: Stage::Fighting,
            since: 0.0,
            quiet: 0.0,
            clock: 0.0,
            room: Room::new(site, 0, theme, strength(0, players), &mut dice),
            group: Group::default(),
            fight: None,
            dice,
        }
    }

    pub(crate) fn won(&self) -> bool {
        let clear = matches!(self.stage, Stage::Won | Stage::Over) && self.group.hearts > 0;
        self.fight.as_ref().map_or(clear, Fight::won)
    }

    /// The end of the run in a few words.
    pub(crate) fn outcome(&self) -> String {
        let boss = match self.site {
            Site::Dungeon => "The jailer",
            Site::Sewer => "The giant worm",
        };
        match (self.won(), self.room.number) {
            (true, _) => format!("{boss} is beaten"),
            (_, ROOMS) => format!("{boss} wins"),
            (_, room) => {
                let place = self.site.room();
                format!("You reached {place} {} of {}", room + 1, ROOMS + 1)
            }
        }
    }

    /// The share of the strength of the enemies that is left, while there are any.
    pub(crate) fn strength(&self) -> Option<f32> {
        if let Some(fight) = &self.fight {
            return Some(fight.strength());
        }
        let alive = self
            .room
            .creatures
            .iter()
            .filter(|creature| creature.alive());
        let left: u32 = alive.map(Creature::effort).sum();
        (self.stage == Stage::Fighting).then(|| left as f32 / self.room.effort.max(1) as f32)
    }

    /// The middle of each attacker, and the share of the time that is left to stop it.
    pub(crate) fn threats(&self) -> impl Iterator<Item = (Vec3, f32)> {
        self.room.creatures.iter().filter_map(|creature| {
            let middle = creature.at() + Vec3::Y * creature.middle();
            Some((middle, creature.warning()?))
        })
    }

    /// Something is awake that attacks the players.
    pub(crate) fn tense(&self) -> bool {
        match &self.fight {
            Some(fight) => fight.fierce(),
            None => {
                self.stage == Stage::Fighting && self.room.creatures.iter().any(Creature::awake)
            }
        }
    }

    pub(crate) fn place(&self) -> String {
        let place = self.site.room();
        if self.room.number == ROOMS {
            return format!("Last {place}");
        }
        let start = place[..1].to_uppercase();
        format!(
            "{start}{} {} of {}",
            &place[1..],
            self.room.number + 1,
            ROOMS + 1
        )
    }

    /// What the players should do now.
    pub(crate) fn goal(&self) -> String {
        if let Some(fight) = &self.fight {
            return fight.goal();
        }
        match self.stage {
            Stage::Fighting if self.threats().next().is_some() => {
                "Shoot the ring to stop the attack"
            }
            Stage::Fighting
                if self
                    .room
                    .creatures
                    .iter()
                    .any(|c| c.kind == Kind::Giant && c.alive()) =>
            {
                "Beat the giant worm"
            }
            Stage::Fighting | Stage::Jailer => "Shoot every creature",
            Stage::Prizes => "Shoot the prize you want",
            Stage::Doors if self.site == Site::Sewer => "Shoot a grate to go on",
            Stage::Doors => "Shoot a door to go on",
            Stage::Leaving(_) => return format!("On to the next {}", self.site.room()),
            Stage::Won | Stage::Lost | Stage::Over if self.won() => return self.outcome(),
            Stage::Won | Stage::Lost | Stage::Over => {
                return format!("The {} wins", self.site.name());
            }
        }
        .into()
    }

    /// The share of the pedestals that is above the floor.
    pub(crate) fn risen(&self) -> f32 {
        match self.stage {
            Stage::Prizes => ease(self.since / RISE),
            Stage::Doors => 1.0 - ease(self.since / SINK),
            _ => 0.0,
        }
    }

    /// The prizes, or the doors, can be shot now.
    pub(crate) fn offers(&self) -> bool {
        match self.stage {
            Stage::Prizes => self.since >= RISE,
            Stage::Doors => self.since >= SINK,
            _ => false,
        }
    }

    /// How wide the chosen door is open, and the share of the way to it.
    pub(crate) fn leaving(&self) -> (f32, f32) {
        match self.stage {
            Stage::Leaving(_) => (ease(self.since / OPEN), ease((self.since - OPEN) / GLIDE)),
            _ => (0.0, 0.0),
        }
    }

    /// The darkness between two rooms.
    pub(crate) fn shade(&self) -> f32 {
        match self.stage {
            Stage::Leaving(_) => (self.since - OPEN - GLIDE + FADE) / FADE,
            Stage::Fighting | Stage::Jailer => 1.0 - self.since / FADE,
            _ => 0.0,
        }
        .clamp(0.0, 1.0)
    }

    const fn begin(&mut self, stage: Stage) {
        self.stage = stage;
        self.since = 0.0;
        self.quiet = 0.0;
    }

    /// `players` is the number of people who can shoot now. The rooms ahead follow it.
    pub(crate) fn advance(&mut self, seconds: f32, players: usize) -> Vec<Event> {
        let mut events = Vec::new();
        self.room.started = true;
        self.since += seconds;
        self.quiet += seconds;
        self.clock += seconds;
        // During the fight too, which leaves this to the run.
        self.group.heal(seconds);
        for creature in &mut self.room.creatures {
            creature.since += seconds;
        }
        match self.stage {
            Stage::Fighting => {
                self.stir(seconds, players, &mut events);
                let calm =
                    |c: &Creature| c.kind == Kind::Chest || c.act == Act::Dying && c.since > 1.0;
                if self.group.fallen() {
                    self.begin(Stage::Lost);
                    events.push(Event::Lost);
                } else if self.room.creatures.iter().all(calm) && self.room.number == ROOMS {
                    self.begin(Stage::Won);
                    events.push(Event::Won);
                } else if self.room.creatures.iter().all(calm) {
                    let mut prizes = Prize::ALL.to_vec();
                    prizes.retain(|prize| prize.helps(self.site, &self.group));
                    self.dice.shuffle(&mut prizes);
                    prizes.truncate(3);
                    self.room.prizes = prizes;
                    if !self.room.hurt {
                        self.group.hurry();
                    }
                    self.begin(Stage::Prizes);
                    events.push(Event::Cleared);
                }
            }
            Stage::Prizes if self.quiet >= IDLE => {
                self.take(None, self.room.prizes[0]);
                self.begin(Stage::Doors);
                events.push(Event::Took(0));
            }
            Stage::Doors if self.quiet >= IDLE => {
                self.begin(Stage::Leaving(0));
                events.push(Event::Chose(0));
            }
            Stage::Leaving(door) if self.since >= OPEN + GLIDE => {
                let number = self.room.number + 1;
                if let Some(theme) = self.room.doors[door] {
                    let hits = self.group.scaled(strength(number, players));
                    self.room = Room::new(self.site, number, theme, hits, &mut self.dice);
                    self.begin(Stage::Fighting);
                } else {
                    self.room = Room::bare(number, self.room.theme);
                    self.fight = Some(Fight::new(self.dice.roll(u32::MAX)));
                    self.begin(Stage::Jailer);
                }
                events.push(Event::Entered);
            }
            Stage::Won | Stage::Lost if self.since >= PAUSE => {
                self.begin(Stage::Over);
                events.push(Event::Finished);
            }
            _ => {}
        }
        events
    }

    /// Moves the creatures, and lets them attack one after another.
    fn stir(&mut self, seconds: f32, players: usize, events: &mut Vec<Event>) {
        if !self.room.creatures.iter().any(Creature::awake) {
            // Nobody waits for the next one in an empty room.
            let next = self
                .room
                .creatures
                .iter_mut()
                .filter(|creature| creature.alive())
                .min_by(|a, b| a.wakes.total_cmp(&b.wakes));
            if let Some(next) = next {
                next.wakes = next.wakes.min(self.since.max(1.5) + 0.5);
            }
        }
        let pause = self.pause();
        self.room.rest -= seconds;
        for id in 0..self.room.creatures.len() {
            let blocked = self.blocked(id);
            if self.room.creatures[id].act == Act::Diving && self.room.creatures[id].since >= DIVE {
                self.surface(id);
                events.push(Event::Rippled(id));
            }
            let creature = &mut self.room.creatures[id];
            let waits = matches!(creature.kind, Kind::Rat | Kind::Roach) && blocked;
            if creature.act == Act::Coming && creature.held != waits {
                creature.held = waits;
                creature.turn += 1;
            }
            if creature.act == Act::Waking && creature.out < 1.0 {
                creature.out = (creature.since / creature.waking()).min(1.0);
            }
            let (kind, attack) = (creature.kind, creature.kind.attack());
            match creature.act {
                Act::Dormant if self.since >= creature.wakes && kind.swims() => {
                    creature.begin(Act::Rippling);
                    events.push(Event::Rippled(id));
                }
                Act::Dormant if self.since >= creature.wakes => creature.begin(Act::Waking),
                Act::Rippling if creature.since >= RIPPLE => {
                    creature.begin(Act::Waking);
                    events.push(Event::Splashed(id));
                }
                Act::Waking if creature.since >= creature.waking() => creature.begin(Act::Coming),
                Act::Coming if creature.away <= kind.near() => creature.begin(Act::Ready),
                Act::Coming if !blocked => {
                    let hops = matches!(kind, Kind::Slime | Kind::Slimelet);
                    let flies = (0.15..0.57).contains(&(creature.since % attack.seconds));
                    if !hops || flies {
                        let away = creature.away - kind.speed() * seconds;
                        creature.away = away.max(kind.near());
                    }
                }
                Act::Threatening if creature.since >= creature.warning - attack.hit => {
                    creature.begin(Act::Striking);
                }
                Act::Striking if !creature.struck && creature.since >= attack.hit => {
                    creature.struck = true;
                    self.room.rest = pause;
                    self.room.hurt = true;
                    if self.group.hearts > 0 {
                        self.group.hurt();
                        events.push(Event::Hurt(id));
                    }
                }
                Act::Striking if creature.since >= attack.seconds => {
                    if kind.swims() {
                        creature.begin(Act::Diving);
                        events.push(Event::Splashed(id));
                    } else {
                        creature.begin(Act::Coming);
                    }
                }
                Act::Reeling if creature.since < RECOIL => {
                    creature.away = (creature.away + RECOIL_SPEED * seconds).min(creature.home);
                }
                Act::Reeling if creature.since >= REEL => creature.begin(Act::Coming),
                _ => {}
            }
        }
        if self.room.rest <= 0.0 && self.threats().count() < players.clamp(1, THREATS) {
            let creatures = self.room.creatures.iter_mut().enumerate();
            let ready = creatures.filter(|(_, c)| c.act == Act::Ready);
            if let Some((id, next)) = ready.max_by(|a, b| a.1.since.total_cmp(&b.1.since)) {
                next.begin(Act::Threatening);
                events.push(Event::Threatened(id));
                next.warning = WARNING * self.group.pace;
                next.guard = match next.kind {
                    Kind::Giant => self.group.guard(players),
                    _ => 1,
                };
                self.room.rest = pause;
            }
        }
    }

    /// Lets a worm rise at a place where no other worm is.
    fn surface(&mut self, id: usize) {
        let mut free = sewer::pools(self.room.creatures[id].kind);
        free.retain(|(path, away)| {
            let taken = |c: &Creature| c.path == *path && (c.away - *away).abs() < 0.1 && c.alive();
            !self.room.creatures.iter().any(taken)
        });
        let (path, away) = free[self.dice.roll(free.len() as u32) as usize];
        let worm = &mut self.room.creatures[id];
        (worm.path, worm.away, worm.home) = (path, away, away);
        worm.begin(Act::Rippling);
    }

    /// Seconds between two attacks.
    fn pause(&self) -> f32 {
        (REST - HURRY * self.room.number as f32) * self.group.pace
    }

    /// Another creature stands in the way.
    fn blocked(&self, id: usize) -> bool {
        let me = &self.room.creatures[id];
        me.kind != Kind::Bat
            && self.room.creatures.iter().any(|other| {
                let (ahead, apart) = (me.away - other.away, me.at() - other.at());
                let stands = other.alive() && other.kind != Kind::Bat && other.perched() < 1.0;
                stands && ahead > 0.0 && ahead < 1.1 && apart.xy().length() < 0.5
            })
    }

    /// `aimed` is what the shot met. It was fired `ago` seconds before now.
    pub(crate) fn shoot(&mut self, by: Shooter, aimed: Option<Aimed>, ago: f32) -> Vec<Event> {
        if self.clock < GRACE || self.group.fallen() {
            return Vec::new();
        }
        self.quiet = 0.0;
        if let Some(Aimed::Creature { id, .. }) = aimed
            && let chest = &mut self.room.creatures[id]
            && (chest.kind, chest.act) == (Kind::Chest, Act::Dormant)
        {
            chest.begin(Act::Opened);
            self.group.count(by, 200);
            return vec![Event::Opened { by, points: 200 }];
        }
        if let Some(Aimed::Prop(prop)) = aimed
            && !self.room.broken.contains(&prop)
        {
            self.room.broken.push(prop);
            self.group.count(by, SCRAP);
            return vec![Event::Broke {
                by,
                prop,
                points: SCRAP,
            }];
        }
        match (self.stage, aimed) {
            (Stage::Fighting, aimed) => self.hit(by, aimed, ago),
            (Stage::Prizes, Some(Aimed::Prize(index))) if self.offers() => {
                self.take(Some(by), self.room.prizes[index]);
                self.begin(Stage::Doors);
                vec![Event::Took(index)]
            }
            (Stage::Doors, Some(Aimed::Door(index))) if self.offers() => {
                self.begin(Stage::Leaving(index));
                vec![Event::Chose(index)]
            }
            // Between two fights, a miss costs nobody a streak.
            _ => vec![Event::Missed],
        }
    }

    fn hit(&mut self, by: Shooter, aimed: Option<Aimed>, ago: f32) -> Vec<Event> {
        let target = match aimed {
            Some(Aimed::Creature { id, shield })
                if self.room.creatures[id].alive() && !self.room.creatures[id].hidden() =>
            {
                (id, shield)
            }
            _ => {
                // The last creature can fall just before another player's shot at it.
                if self.room.creatures.iter().any(Creature::alive) {
                    self.group.count(by, 0);
                }
                return vec![Event::Missed];
            }
        };
        let (id, shield) = target;
        let pause = self.pause();
        let creature = &mut self.room.creatures[id];
        if creature.act == Act::Dormant {
            creature.begin(Act::Waking);
        }
        if shield {
            self.group.count(by, 0);
            return vec![Event::Clang(id)];
        }
        let threatened = creature.stoppable(ago);
        creature.hits = creature.hits.saturating_sub(self.group.power);
        let killed = creature.hits == 0;
        let points = 25 + if killed { 50 } else { 0 } + if threatened { 25 } else { 0 };
        let mut events = vec![Event::Hit { by, id, points }];
        creature.guard -= u32::from(threatened && creature.guard > 0);
        let stopped = threatened && (creature.guard == 0 || killed);
        if stopped {
            events.push(Event::Stopped { by });
            self.room.rest = pause;
            if creature.struck {
                self.group.spare();
            }
        }
        if killed {
            creature.begin(Act::Dying);
            events.push(Event::Killed(id));
            if let (Kind::Slime, Path::Lane(side)) = (creature.kind, creature.path) {
                let away = creature.away;
                // Halves that would meet a column stay on the lane, one behind the other.
                let (step, behind) = if away > COLUMN - 1.0 {
                    (0.03, 0.5)
                } else {
                    (0.1, 0.0)
                };
                for (side, away) in [(side - step, away), (side + step, away + behind)] {
                    let mut half = Creature::new(Kind::Slimelet, Path::Lane(side), away);
                    // Room to step back.
                    half.home = away + 1.0;
                    half.begin(Act::Coming);
                    self.room.creatures.push(half);
                }
            }
        } else if stopped {
            if creature.kind.swims() {
                creature.begin(Act::Diving);
                events.push(Event::Splashed(id));
            } else {
                creature.begin(Act::Reeling);
            }
        }
        self.group.count(by, points);
        events
    }

    fn take(&mut self, by: Option<Shooter>, prize: Prize) {
        let group = &mut self.group;
        match prize {
            Prize::Heart => {
                group.most += 1;
                group.hearts += 1;
            }
            Prize::Potion => group.hearts = (group.hearts + POTION).min(group.most),
            Prize::Key => group.keys += 1,
            Prize::Scroll => group.power += 1,
            Prize::Fungus => group.light += 1,
            Prize::Coin => {
                if let Some(by) = by {
                    Score::of(&mut group.scores, by);
                }
                for score in &mut group.scores {
                    score.points += COIN;
                }
            }
        }
    }
}

/// Hits that the creatures of a room take together, at the normal pace.
fn strength(room: usize, players: usize) -> u32 {
    (8 + 4 * room as u32) * (players.max(1) as u32 + 1) / 2
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use expect_test::expect;

    use super::super::group::WOUND;
    use super::super::sounds::tests::clips;
    use super::*;
    use crate::players::LATEST;
    use crate::window::within_room;

    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const FRAME: f32 = 1.0 / 60.0;

    /// Advances until the jailer or the end, with one shot every `pace` seconds at what `aim`
    /// chooses, and checks each frame.
    fn play(
        site: Site,
        seed: u32,
        players: usize,
        pace: f32,
        aim: impl Fn(&Run) -> Option<Aimed>,
        check: impl Fn(&Run),
    ) -> (Run, String) {
        let mut run = Run::new(site, seed, players);
        let mut log = String::new();
        let mut next = 2.0;
        let _ = writeln!(log, "  0.0 {}", room(&run));
        while !matches!(run.stage, Stage::Jailer | Stage::Over) {
            assert!(run.clock < 600.0, "seed {seed} never ends: {run:?}");
            let mut events = run.advance(FRAME, players);
            if run.clock >= next {
                next += pace;
                events.extend(run.shoot(ONE, aim(&run), 0.0));
            }
            check(&run);
            for event in events {
                let line = match event {
                    Event::Hurt(id) => format!("{:?} hurts", run.room.creatures[id].kind),
                    Event::Took(index) => {
                        format!("{:?} of {:?}", run.room.prizes[index], run.room.prizes)
                    }
                    Event::Entered if run.stage == Stage::Fighting => room(&run),
                    Event::Cleared | Event::Entered | Event::Won | Event::Lost => {
                        format!("{event:?}")
                    }
                    _ => continue,
                };
                let _ = writeln!(log, "{:5.1} {line}", run.clock);
            }
        }
        let group = &run.group;
        let points: u32 = group.scores.iter().map(|score| score.points).sum();
        let _ = writeln!(
            log,
            "{} of {} hearts, {points} points",
            group.hearts, group.most
        );
        (run, log)
    }

    #[test]
    fn nobody_chooses_for_a_group_that_shoots() {
        for stage in [Stage::Prizes, Stage::Doors] {
            let mut run = Run::new(Site::Dungeon, 1, 1);
            run.room.prizes = vec![Prize::ALL[0]];
            run.begin(stage);
            let seconds = |run: &mut Run, seconds: f32| {
                for _ in 0..(seconds / FRAME) as u32 {
                    run.advance(FRAME, 1);
                }
            };
            for _ in 0..4 {
                seconds(&mut run, IDLE - 1.0);
                assert_eq!(run.stage, stage);
                run.shoot(ONE, None, 0.0);
            }
            seconds(&mut run, IDLE + 1.0);
            assert_ne!(run.stage, stage);
        }
    }

    fn room(run: &Run) -> String {
        let kinds: Vec<_> = run
            .room
            .creatures
            .iter()
            .map(|creature| creature.kind)
            .collect();
        format!("{:?} {kinds:?}", run.room.theme)
    }

    /// Stops attacks, then shoots the nearest creature, and takes the first prize and door.
    fn careful(run: &Run) -> Option<Aimed> {
        let nearest = run
            .room
            .creatures
            .iter()
            .enumerate()
            .filter(|(_, creature)| creature.alive() && !creature.hidden())
            .min_by(|(_, a), (_, b)| {
                let rank = |c: &Creature| c.away + c.warning().unwrap_or(10.0);
                rank(a).total_cmp(&rank(b))
            });
        match run.stage {
            Stage::Fighting => nearest.map(|(id, _)| Aimed::Creature { id, shield: false }),
            Stage::Prizes => Some(Aimed::Prize(0)),
            Stage::Doors => Some(Aimed::Door(0)),
            _ => None,
        }
    }

    #[test]
    fn a_careful_player_reaches_the_jailer() {
        let (run, log) = play(Site::Dungeon, 7, 1, 0.9, careful, |_| {});
        assert_eq!((run.stage, run.room.number), (Stage::Jailer, ROOMS));
        expect![[r#"
              0.0 Cellar [Slime, Slime, Bat, Bat]
             11.1 Cleared
             12.8 Scroll of [Scroll, Coin, Heart]
             16.9 Nest [Bat, Spider, Bat, Spider, Bat, Spider, Bat, Spider, Bat, Bat, Spider]
             27.3 Cleared
             29.0 Scroll of [Scroll, Key, Coin]
             33.1 Treasury [Skeleton, Mimic, Skeleton, Chest, Skeleton, Skeleton, Chest]
             42.6 Cleared
             44.3 Key of [Key, Coin, Heart]
             48.4 Cellar [Bat, Bat, Slime, Bat, Bat, Slime, Bat, Slime, Slime, Slime, Bat, Slime]
             70.5 Cleared
             72.2 Heart of [Heart, Coin, Key]
             76.3 Entered
            6 of 6 hearts, 3775 points
        "#]]
        .assert_eq(&log);
    }

    /// Seconds from the warning of a skeleton's attack to its arrival.
    fn attack_time(run: &mut Run) -> f32 {
        run.room.creatures = vec![Creature::new(Kind::Skeleton, Path::Lane(0.0), 4.4)];
        run.room.creatures[0].begin(Act::Ready);
        run.room.rest = 0.0;
        while run.threats().next().is_none() {
            run.advance(FRAME, 1);
        }
        let start = run.clock;
        while run.advance(FRAME, 1) != [Event::Hurt(0)] {}
        run.clock - start
    }

    #[test]
    fn attacks_follow_how_well_the_group_plays() {
        let mut run = Run::new(Site::Dungeon, 1, 1);
        let normal = attack_time(&mut run);
        assert!((normal - WARNING).abs() < 0.05, "{normal}");
        // The first attack took a heart.
        let slower = attack_time(&mut run);
        assert!(slower > normal * 1.1, "{slower}");

        for (hurt, faster) in [(true, false), (false, true)] {
            let mut run = Run::new(Site::Dungeon, 1, 1);
            run.room.creatures.clear();
            run.room.hurt = hurt;
            assert_eq!(run.advance(FRAME, 1), [Event::Cleared]);
            assert_eq!(run.group.pace < 1.0, faster);
        }
    }

    #[test]
    fn a_run_ends_when_nobody_shoots() {
        let (run, log) = play(Site::Dungeon, 3, 1, f32::INFINITY, |_| None, |_| {});
        assert_eq!((run.stage, run.room.number), (Stage::Over, 0));
        expect![[r#"
              0.0 Crypt [Skeleton, Skeleton]
             11.1 Skeleton hurts
             15.3 Skeleton hurts
             20.2 Skeleton hurts
             26.2 Skeleton hurts
             32.9 Skeleton hurts
             33.2 Lost
            0 of 5 hearts, 0 points
        "#]]
        .assert_eq(&log);
    }

    #[test]
    fn every_seed_and_group_makes_rooms_that_can_be_played() {
        for (site, seed) in seeds() {
            for players in [1, 2, 4, 9] {
                let check = |run: &Run| {
                    assert!(run.threats().count() <= players.min(THREATS), "seed {seed}");
                    for creature in run.room.creatures.iter().filter(|c| c.alive()) {
                        let at = creature.at();
                        let context = format!("{site:?} {seed}, {players} players: {creature:?}");
                        let edge = SIGHT * (DESIGN_EYE.z - at.z);
                        let inside = at.x.abs() < edge * 0.9 || creature.out < 1.0;
                        assert!(inside, "off the screen: {context}");
                        if site == Site::Dungeon && creature.kind != Kind::Bat {
                            let column = Vec3::new(run.room.columns, at.y, -COLUMN);
                            let beside = Vec3::new(at.x.abs(), at.y, at.z);
                            let far = column.distance(beside);
                            // Half the width of a column, and of the creature.
                            let width = 0.42
                                + if creature.kind == Kind::Slimelet {
                                    0.24
                                } else {
                                    0.33
                                };
                            assert!(far > width, "in a column: {context}");
                        }
                    }
                };
                // Groups shoot faster, and the shots here never miss.
                let (run, _) = play(site, seed, players, 0.8 / players as f32, careful, check);
                let end = match site {
                    Site::Dungeon => Stage::Jailer,
                    Site::Sewer => Stage::Over,
                };
                assert_eq!(run.stage, end, "{site:?} {seed}, {players} players");
                assert_eq!(run.won(), site == Site::Sewer, "{site:?} {seed}");
                assert!(run.clock < 300.0, "seed {seed} takes {} s", run.clock);
            }
        }
    }

    #[test]
    fn a_full_room_is_still_stronger_for_a_larger_group() {
        for (site, seed) in seeds() {
            for players in [1, 2, 4, 9] {
                let mut run = Run::new(site, seed, players);
                let theme = run.room.theme;
                let want = strength(ROOMS - 1, players);
                run.room = Room::new(site, ROOMS - 1, theme, want, &mut run.dice);
                let got = run.room.effort;
                let context = format!("{seed}, {players} players, {:?}", run.room.theme);
                assert!(
                    (want..want + 4).contains(&got),
                    "{got}, not {want}: {context}"
                );
                assert!(run.room.creatures.len() <= CROWD, "{context}");
            }
        }
    }

    #[test]
    fn prizes_differ_and_always_help() {
        for (site, seed) in seeds() {
            let mut run = Run::new(site, seed, 1);
            for _ in 0..ROOMS {
                run.room.creatures.clear();
                run.advance(FRAME, 1);
                assert_eq!(run.stage, Stage::Prizes);
                let prizes = run.room.prizes.clone();
                assert_eq!(prizes.len(), 3, "seed {seed}: {prizes:?}");
                for (index, prize) in prizes.iter().enumerate() {
                    assert!(prize.helps(site, &run.group), "seed {seed}: {prize:?}");
                    assert!(!prizes[..index].contains(prize), "seed {seed}: {prizes:?}");
                }
                run.advance(RISE, 1);
                run.shoot(
                    ONE,
                    Some(Aimed::Prize(run.dice.clone().roll(3) as usize)),
                    0.0,
                );
                run.advance(SINK, 1);
                run.shoot(ONE, Some(Aimed::Door(0)), 0.0);
                run.advance(OPEN + GLIDE, 1);
            }
            assert_eq!(run.room.number, ROOMS);
        }
    }

    fn seeds() -> impl Iterator<Item = (Site, u32)> {
        let sites = [Site::Dungeon, Site::Sewer].into_iter();
        sites.flat_map(|site| (0..60).map(move |seed| (site, seed)))
    }

    #[test]
    fn a_careful_player_beats_the_giant_worm() {
        let (run, log) = play(Site::Sewer, 7, 1, 0.9, careful, |_| {});
        assert!(run.won());
        expect![[r#"
              0.0 Swarm [Worm, Roach, Roach, Roach, Roach, Roach]
              9.3 Cleared
             11.0 Fungus of [Fungus, Coin, Heart]
             15.1 Warren [Rat, Rat, Rat, Roach, Roach, Roach, Roach, Rat, Rat, Rat, Rat, Rat]
             29.1 Cleared
             30.8 Fungus of [Fungus, Scroll, Coin]
             34.9 Swarm [Worm, Roach, Worm, Roach, Roach, Roach, Roach, Roach, Worm, Worm, Roach, Roach]
             63.3 Cleared
             65.0 Scroll of [Scroll, Heart, Coin]
             69.1 Warren [Rat, Rat, Roach, Roach, Roach, Rat, Rat, Rat, Roach, Rat, Roach, Rat]
             84.9 Cleared
             86.6 Heart of [Heart, Scroll, Coin]
             90.7 Lair [Rat, Roach, Roach, Rat, Giant, Roach, Rat, Roach, Roach, Rat, Roach, Rat]
             98.6 Giant hurts
            106.9 Giant hurts
            111.8 Giant hurts
            120.0 Won
            3 of 6 hearts, 5475 points
        "#]]
        .assert_eq(&log);
    }

    #[test]
    fn a_stopped_worm_rises_at_another_place() {
        let mut run = facing(Kind::Worm);
        let before = run.room.creatures[0].at();
        run.shoot(ONE, BODY, 0.0);
        assert_eq!(run.room.creatures[0].act, Act::Diving);
        run.advance(SUNK, 1);
        assert!(run.room.creatures[0].hidden());
        assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
        assert_eq!(run.advance(DIVE - SUNK, 1), [Event::Rippled(0)]);
        let pool = run.room.creatures[0].pool();
        assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
        assert_eq!(run.advance(RIPPLE, 1), [Event::Splashed(0)]);
        assert_eq!(run.room.creatures[0].act, Act::Waking);
        assert_eq!(Some(run.room.creatures[0].at()), pool);
        assert!(run.room.creatures[0].at().distance(before) > 1.0);
    }

    #[test]
    fn the_giant_worm_takes_more_than_one_hit_to_stop() {
        let mut run = facing(Kind::Giant);
        (run.room.creatures[0].hits, run.room.creatures[0].guard) = (9, 2);
        assert!(
            !run.shoot(ONE, BODY, 0.0)
                .contains(&Event::Stopped { by: ONE })
        );
        assert!(
            run.shoot(ONE, BODY, 0.0)
                .contains(&Event::Stopped { by: ONE })
        );
    }

    #[test]
    fn a_rat_leaves_its_den_without_a_jump() {
        for tunnel in [[sewer::Piece::Pipes; 2], [sewer::Piece::Passage; 2]] {
            for (path, home) in sewer::beds(tunnel) {
                let mut run = facing(Kind::Rat);
                run.room.creatures = vec![Creature::new(Kind::Rat, path, home)];
                run.room.creatures[0].wakes = 0.0;
                let mut last = run.room.creatures[0].at();
                while run.room.creatures[0].act != Act::Ready {
                    run.advance(FRAME, 1);
                    let at = run.room.creatures[0].at();
                    let step = at.distance(last);
                    assert!(step < 0.12, "{step} m in one frame from {last} on {path:?}");
                    last = at;
                }
            }
        }
    }

    /// A room with one creature that is about to attack.
    fn facing(kind: Kind) -> Run {
        let site = match kind {
            Kind::Rat | Kind::Roach | Kind::Worm | Kind::Giant => Site::Sewer,
            _ => Site::Dungeon,
        };
        let mut run = Run::new(site, 1, 1);
        run.advance(GRACE, 1);
        let place = (Path::Lane(0.0), kind.near());
        let (path, home) = if kind.swims() {
            sewer::pools(kind)[0]
        } else {
            place
        };
        run.room.creatures = vec![Creature::new(kind, path, home)];
        run.room.creatures[0].begin(Act::Threatening);
        run
    }

    const BODY: Option<Aimed> = Some(Aimed::Creature {
        id: 0,
        shield: false,
    });

    #[test]
    fn a_hit_stops_an_attack_only_before_it_arrives() {
        for late in [false, true] {
            let mut run = facing(Kind::Skeleton);
            let mut hurt = false;
            let end = WARNING + if late { 0.05 } else { -0.05 };
            for _ in 0..(end / FRAME) as u32 {
                hurt |= run.advance(FRAME, 1).contains(&Event::Hurt(0));
            }
            assert_eq!(hurt, late);
            let events = run.shoot(ONE, BODY, 0.0);
            assert_eq!(events.contains(&Event::Stopped { by: ONE }), !late);
            assert_eq!(run.room.creatures[0].act == Act::Reeling, !late);
        }
    }

    #[test]
    fn a_shot_that_is_reported_late_still_stops_the_attack() {
        for (ago, stops) in [(0.2, true), (0.05, false)] {
            let mut run = facing(Kind::Skeleton);
            run.group.hearts = 1;
            run.advance(WARNING - Kind::Skeleton.attack().hit, 1);
            let events = run.advance(Kind::Skeleton.attack().hit + 0.1, 1);
            assert_eq!(events, [Event::Hurt(0)]);
            assert_eq!(run.stage, Stage::Fighting, "a report can still arrive");
            let events = run.shoot(ONE, BODY, ago);
            assert_eq!(events.contains(&Event::Stopped { by: ONE }), stops);
            assert_eq!(run.group.hearts, u32::from(stops));
            run.advance(LATEST, 1);
            assert_eq!(run.stage == Stage::Lost, !stops);
        }
    }

    #[test]
    fn a_run_goes_on_and_ends_when_everyone_leaves_after_a_room() {
        for site in [Site::Dungeon, Site::Sewer] {
            let mut run = Run::new(site, 1, 1);
            run.room.creatures.clear();
            while run.stage != Stage::Over {
                run.advance(FRAME, 1);
                assert!(run.clock < 150.0, "{:?} never ends", run.stage);
            }
            assert_eq!((run.room.number, run.won()), (1, false));
        }
    }

    /// Whether a point is inside the screen. `at` is above the floor.
    fn seen(eye: Vec3, aspect: f32, at: Vec3) -> bool {
        let line = at + Vec3::Y * FLOOR - eye;
        let glass = eye + line * (eye.z / -line.z);
        glass.x.abs() < WIDTH / 2.0 && glass.y.abs() < WIDTH / 2.0 / aspect
    }

    #[test]
    fn everything_to_shoot_is_on_the_screen_for_every_player_and_window() {
        let mut targets = vec![("the head of the jailer", Vec3::new(0.0, 2.3, -6.4))];
        targets.push(("the raised key", Vec3::new(-0.9, 2.7, -6.4)));
        for side in [-1.0, 1.0] {
            targets.push(("a door", Vec3::new(side * 3.4, 1.5, -12.0)));
            targets.push(("a prize", Vec3::new(side * 1.5, 1.1, -5.0)));
            for kind in [Kind::Spider, Kind::Slimelet, Kind::Skeleton, Kind::Mimic] {
                let mut creature = Creature::new(kind, Path::Lane(side * LANES[6]), kind.near());
                creature.begin(Act::Ready);
                let at = creature.at() + Vec3::Y * creature.middle();
                targets.push(("a creature on the floor", at));
            }
        }
        for (path, _) in sewer::cracks([sewer::Piece::Straight; 2]) {
            let mut roach = Creature::new(Kind::Roach, path, Kind::Roach.near());
            roach.begin(Act::Ready);
            targets.push(("a roach", roach.at()));
        }
        for (path, away) in sewer::beds([sewer::Piece::Pipes; 2]) {
            let mut rat = Creature::new(Kind::Rat, path, away);
            (rat.away, rat.out) = (Kind::Rat.near(), 1.0);
            rat.begin(Act::Ready);
            targets.push(("a rat", rat.at() + Vec3::Y * rat.middle()));
        }
        for aspect in [
            9.0 / 16.0,
            4.0 / 3.0,
            16.0 / 10.0,
            16.0 / 9.0,
            21.0 / 9.0,
            32.0 / 9.0,
        ] {
            for x in [-3.0, 0.0, 3.0] {
                for y in [-2.0, 0.0, 2.0] {
                    for z in [0.2, 1.2, 2.0, 6.0] {
                        let eye = within_room(Vec3::new(x, y, z), aspect);
                        for (what, at) in &targets {
                            assert!(
                                seen(eye, aspect, *at),
                                "{what} at {at} from {eye}, {aspect}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_shield_stops_a_shot_and_not_an_attack() {
        let mut run = facing(Kind::Skeleton);
        let shield = Some(Aimed::Creature {
            id: 0,
            shield: true,
        });
        assert_eq!(run.shoot(ONE, shield, 0.0), [Event::Clang(0)]);
        assert_eq!(run.room.creatures[0].act, Act::Threatening);
        assert_eq!(run.room.creatures[0].hits, Kind::Skeleton.hits());
    }

    #[test]
    fn a_slime_splits_and_the_room_is_clear_only_after_both_halves() {
        let mut run = facing(Kind::Slime);
        run.shoot(ONE, BODY, 0.0);
        run.shoot(ONE, BODY, 0.0);
        assert_eq!(run.room.creatures.len(), 3);
        for id in [1, 2] {
            run.advance(2.0, 1);
            assert_eq!(run.stage, Stage::Fighting);
            run.shoot(ONE, Some(Aimed::Creature { id, shield: false }), 0.0);
        }
        assert_eq!(run.advance(1.1, 1), [Event::Cleared]);
    }

    #[test]
    fn a_chest_opens_once_and_does_not_hold_up_the_group() {
        let mut run = facing(Kind::Chest);
        run.room.creatures[0] = Creature::new(Kind::Chest, Path::Lane(0.0), CHEST);
        assert_eq!(run.advance(FRAME, 1), [Event::Cleared]);
        let opened = Event::Opened {
            by: ONE,
            points: 200,
        };
        assert_eq!(run.shoot(ONE, BODY, 0.0), [opened]);
        assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
    }

    #[test]
    fn a_barrel_breaks_once_and_keeps_the_streak() {
        let mut run = facing(Kind::Slime);
        run.shoot(ONE, BODY, 0.0);
        let prop = Some(Aimed::Prop(2));
        let broke = Event::Broke {
            by: ONE,
            prop: 2,
            points: SCRAP,
        };
        assert_eq!(run.shoot(ONE, prop, 0.0), [broke]);
        assert_eq!(run.group.scores[0].streak, 2);
        assert_eq!(run.shoot(ONE, prop, 0.0), [Event::Missed]);
        run.room = Room::new(run.site, 1, run.room.theme, strength(1, 1), &mut run.dice);
        assert_eq!(run.shoot(ONE, prop, 0.0), [broke]);
    }

    #[test]
    fn a_shot_before_the_prizes_are_up_takes_nothing() {
        let mut run = facing(Kind::Bat);
        run.shoot(ONE, BODY, 0.0);
        run.advance(1.1, 1);
        assert_eq!(run.stage, Stage::Prizes);
        assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0)), 0.0), [Event::Missed]);
        run.advance(RISE, 1);
        assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0)), 0.0), [Event::Took(0)]);
        assert_eq!(run.shoot(ONE, Some(Aimed::Door(0)), 0.0), [Event::Missed]);
        assert_eq!(run.group.scores[0].shots, 1);
    }

    #[test]
    fn the_jailer_meets_what_the_group_carries() {
        let mut run = facing(Kind::Bat);
        run.group.hearts = 2;
        run.room.doors = vec![None];
        for prize in [Prize::Heart, Prize::Key, Prize::Scroll] {
            run.take(Some(ONE), prize);
        }
        run.begin(Stage::Leaving(0));
        assert_eq!(run.advance(OPEN + GLIDE, 1), [Event::Entered]);
        let Run { fight, group, .. } = &mut run;
        let fight = fight.as_mut().unwrap();
        fight.advance(group, GRACE, 1);
        let opened = super::super::rules::Event::LockBroke(0);
        assert!(fight.shoot(group, ONE, None, 0.0).contains(&opened));
        assert_eq!((group.hearts, group.most), (3, 6));
        assert_eq!((group.keys, group.power), (1, 2));
    }

    #[test]
    fn the_mark_of_a_lost_heart_fades_as_fast_in_front_of_the_jailer() {
        let mut run = facing(Kind::Bat);
        for fight in [None, Some(Fight::new(1))] {
            run.fight = fight;
            run.group.hurt();
            run.advance(WOUND / 4.0, 1);
            if let Some(fight) = &mut run.fight {
                fight.advance(&mut run.group, WOUND / 4.0, 1);
            }
            assert!((run.group.wound - 0.75).abs() < 1e-6, "{}", run.group.wound);
        }
    }

    #[test]
    fn acts_last_as_long_as_their_clips() {
        for kind in [
            Kind::Spider,
            Kind::Bat,
            Kind::Slime,
            Kind::Skeleton,
            Kind::Mimic,
            Kind::Rat,
            Kind::Roach,
            Kind::Worm,
        ] {
            let clips = clips(kind.file());
            let attack = kind.attack();
            let mut timed = vec![("die", kind.dying())];
            if !kind.hurries() {
                timed.push((attack.clip, attack.seconds));
            }
            match kind {
                Kind::Mimic => timed.push(("wake", kind.waking())),
                Kind::Worm => timed.push(("rise", kind.waking())),
                _ => {}
            }
            for (name, seconds) in timed {
                let (_, long) = clips.iter().find(|clip| clip.0 == name).unwrap();
                let off = (seconds - *long as f32).abs();
                assert!(off < 0.03, "{name} of {kind:?} is {off} s off its clip");
            }
            for act in [
                Act::Dormant,
                Act::Rippling,
                Act::Waking,
                Act::Coming,
                Act::Ready,
                Act::Striking,
                Act::Reeling,
                Act::Diving,
                Act::Dying,
            ] {
                let mut creature = Creature::new(kind, Path::Lane(0.0), 5.0);
                creature.act = act;
                let (name, ..) = creature.clip();
                assert!(clips.iter().any(|clip| clip.0 == name), "{kind:?} {act:?}");
            }
        }
    }
}
