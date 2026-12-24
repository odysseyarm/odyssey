//! Rules of a run through the dungeon: rooms with creatures, a prize after each room, a choice of
//! doors, and the jailer behind the last one.

use std::f32::consts::PI;

use bevy::math::Vec3;
use bevy::prelude::Resource;

use super::group::{Dice, Group};
use super::rules::Fight;
use crate::players::Shooter;
use crate::rules::{DESIGN_EYE, Score};
use crate::window::WIDTH;

/// Rooms before the jailer.
pub(crate) const ROOMS: usize = 4;
/// Attacks that players can be warned of at once.
pub(crate) const THREATS: usize = 2;
/// Shots do not count in this time, because one of them opened the game.
const GRACE: f32 = 1.0;
/// Seconds between the warning of an attack and its arrival.
const WARNING: f32 = 1.6;
/// Seconds between two attacks in the first room, and how much shorter they are in each room after.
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
/// Seconds to look at the end of a lost run.
const PAUSE: f32 = 2.5;
/// Creatures in a room, not counting the slimes that a slime splits into.
const CROWD: usize = 12;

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
        }
    }

    pub(crate) const fn scale(self) -> f32 {
        match self {
            Self::Slimelet => 0.6,
            _ => 1.0,
        }
    }

    const fn hits(self) -> u32 {
        match self {
            Self::Bat | Self::Slimelet => 1,
            Self::Spider | Self::Slime => 2,
            Self::Skeleton | Self::Mimic => 4,
            Self::Chest => 0,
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
        }
    }

    /// The distance from the glass at which it attacks. The floor is visible from 3.4 m.
    const fn near(self) -> f32 {
        match self {
            Self::Bat => 3.6,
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
            _ => 0.0,
        }
    }

    const fn dying(self) -> f32 {
        match self {
            Self::Spider => 1.08,
            Self::Bat => 0.71,
            Self::Slime | Self::Slimelet => 0.79,
            Self::Skeleton => 1.0,
            Self::Mimic | Self::Chest => 0.92,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Dormant,
    Waking,
    Coming,
    /// Waits for its turn to attack.
    Ready,
    Threatening,
    Striking,
    Reeling,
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
    /// Share of half the screen.
    side: f32,
    home: f32,
    away: f32,
    /// Seconds after which it wakes by itself.
    wakes: f32,
    struck: bool,
}

impl Creature {
    const fn new(kind: Kind, side: f32, home: f32) -> Self {
        Self {
            kind,
            act: Act::Dormant,
            turn: 0,
            since: 0.0,
            hits: kind.hits(),
            side,
            home,
            away: home,
            wakes: f32::INFINITY,
            struck: false,
        }
    }

    const fn begin(&mut self, act: Act) {
        self.act = act;
        self.turn += 1;
        self.since = 0.0;
        self.struck = false;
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
            (Act::Striking, _) => (self.kind.attack().clip, 0.0, matches!(self.kind, Kind::Bat)),
            (Act::Coming, Kind::Spider | Kind::Skeleton) => ("walk", 0.0, true),
            (Act::Coming, Kind::Slime | Kind::Slimelet) => ("hop", 0.0, true),
            (Act::Coming, Kind::Mimic) => ("bite", 0.0, true),
            _ => rests,
        }
    }

    pub(crate) const fn alive(&self) -> bool {
        !matches!(self.act, Act::Dying | Act::Opened) && !matches!(self.kind, Kind::Chest)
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
            Act::Striking if !self.struck => WARNING - self.kind.attack().hit + self.since,
            _ => return None,
        };
        Some((1.0 - passed / WARNING).clamp(0.0, 1.0))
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
        self.perched() * PI
    }

    /// Its place on the floor, or above it. The glass is at 0, and the room is behind it.
    pub(crate) fn at(&self) -> Vec3 {
        const PERCH: f32 = 2.9;
        const HOVER: (f32, f32) = (1.35, 2.3);
        let away = self.away - self.leap();
        let mut up = PERCH * self.perched();
        if self.kind == Kind::Bat {
            let near = self.kind.near();
            let far = ((self.away - near) / (self.home - near)).clamp(0.0, 1.0);
            up = HOVER.0 + (HOVER.1 - HOVER.0) * far;
        }
        if self.act == Act::Dying {
            up = (up - 4.9 * self.since.powi(2)).max(if up > 0.0 { 0.1 } else { 0.0 });
            up -= 0.8 * (self.since - self.kind.dying() - 0.5).max(0.0);
        }
        Vec3::new(self.side * SIGHT * (away + DESIGN_EYE.z), up, -away)
    }

    /// The middle of its body, above its place.
    pub(crate) const fn middle(&self) -> f32 {
        match self.kind {
            Kind::Spider => 0.2,
            Kind::Bat => 0.0,
            Kind::Slime => 0.25,
            Kind::Slimelet => 0.15,
            Kind::Skeleton => 1.1,
            Kind::Mimic | Kind::Chest => 0.35,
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
}

impl Theme {
    const ALL: [Self; 4] = [Self::Nest, Self::Cellar, Self::Crypt, Self::Treasury];

    /// The sign on the door.
    pub(crate) const fn sign(self) -> &'static str {
        match self {
            Self::Nest => "Spiders and bats",
            Self::Cellar => "Slimes and bats",
            Self::Crypt => "Skeletons and spiders",
            Self::Treasury => "Treasure and mimics",
        }
    }

    const fn draw(self, dice: &mut Dice) -> Kind {
        let common = dice.roll(3) > 0;
        match (self, common) {
            (Self::Nest, true) | (Self::Crypt, false) => Kind::Spider,
            (Self::Nest | Self::Cellar, false) => Kind::Bat,
            (Self::Cellar, true) => Kind::Slime,
            (Self::Crypt | Self::Treasury, _) => Kind::Skeleton,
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
}

/// Hearts that a potion gives back, and points that a coin gives to every player.
const POTION: u32 = 3;
const COIN: u32 = 300;

impl Prize {
    const ALL: [Self; 5] = [
        Self::Heart,
        Self::Potion,
        Self::Key,
        Self::Scroll,
        Self::Coin,
    ];

    /// The piece of the kit.
    pub(crate) const fn piece(self) -> &'static str {
        match self {
            Self::Heart => "heart",
            Self::Potion => "potion",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::Coin => "coin",
        }
    }

    pub(crate) const fn sign(self) -> &'static str {
        match self {
            Self::Heart => "One more heart",
            Self::Potion => "Heals 3 hearts",
            Self::Key => "Opens a jailer lock",
            Self::Scroll => "Stronger shots",
            Self::Coin => "300 points each",
        }
    }

    fn helps(self, group: &Group) -> bool {
        match self {
            Self::Heart | Self::Coin => true,
            Self::Potion => group.hearts < group.most,
            // One lock is left for the players.
            Self::Key => group.keys < 2,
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
    Lost,
    Over,
}

/// What a shot met, if it was not the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Aimed {
    Creature { id: usize, shield: bool },
    Prize(usize),
    Door(usize),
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
    /// An attack arrived, and the group lost a heart.
    Hurt(usize),
    Cleared,
    Took(usize),
    Chose(usize),
    Entered,
    Lost,
    Finished,
}

#[derive(Resource, Debug, Clone)]
pub(crate) struct Run {
    pub(crate) stage: Stage,
    /// Seconds in this stage.
    since: f32,
    clock: f32,
    /// Counts from 0. The jailer is in room `ROOMS`.
    pub(crate) room: usize,
    /// Time has passed in this room. Before that, the scene can still be loading.
    pub(crate) started: bool,
    pub(crate) theme: Theme,
    /// Distance of the far columns from the middle of the room.
    pub(crate) columns: f32,
    pub(crate) creatures: Vec<Creature>,
    pub(crate) prizes: Vec<Prize>,
    /// The rooms behind the doors. The jailer has no theme.
    pub(crate) doors: Vec<Option<Theme>>,
    group: Group,
    pub(crate) fight: Option<Fight>,
    /// Hits that the whole room takes.
    effort: u32,
    rest: f32,
    dice: Dice,
}

impl Run {
    pub(crate) fn new(seed: u32, players: usize) -> Self {
        let mut run = Self {
            stage: Stage::Fighting,
            since: 0.0,
            clock: 0.0,
            room: 0,
            started: false,
            theme: Theme::Nest,
            columns: 0.0,
            creatures: Vec::new(),
            prizes: Vec::new(),
            doors: Vec::new(),
            group: Group::default(),
            fight: None,
            effort: 0,
            rest: 0.0,
            dice: Dice::new(seed),
        };
        let theme = Theme::ALL[run.dice.roll(Theme::ALL.len() as u32) as usize];
        run.fill(theme, players);
        run
    }

    pub(crate) fn group(&self) -> &Group {
        self.fight
            .as_ref()
            .map_or(&self.group, |fight| &fight.group)
    }

    pub(crate) fn won(&self) -> bool {
        self.fight.as_ref().is_some_and(Fight::won)
    }

    /// The share of the strength of the enemies that is left, while there are any.
    pub(crate) fn strength(&self) -> Option<f32> {
        if let Some(fight) = &self.fight {
            return Some(fight.strength());
        }
        let alive = self.creatures.iter().filter(|creature| creature.alive());
        let left: u32 = alive.map(Creature::effort).sum();
        (self.stage == Stage::Fighting).then(|| left as f32 / self.effort.max(1) as f32)
    }

    /// The middle of each attacker, and the share of the time that is left to stop it.
    pub(crate) fn threats(&self) -> impl Iterator<Item = (Vec3, f32)> {
        self.creatures.iter().filter_map(|creature| {
            let middle = creature.at() + Vec3::Y * creature.middle();
            Some((middle, creature.warning()?))
        })
    }

    pub(crate) fn place(&self) -> String {
        if self.stage == Stage::Jailer {
            return "Last room".into();
        }
        format!("Room {} of {}", self.room + 1, ROOMS + 1)
    }

    /// What the players should do now.
    pub(crate) fn goal(&self) -> String {
        if let Some(fight) = &self.fight {
            return fight.goal();
        }
        match self.stage {
            Stage::Fighting if self.threats().next().is_some() => {
                "Shoot inside the ring to stop the attack"
            }
            Stage::Fighting | Stage::Jailer => "Shoot every creature",
            Stage::Prizes => "Shoot the prize you want",
            Stage::Doors => "Shoot a door to go on",
            Stage::Leaving(_) => "On to the next room",
            Stage::Lost | Stage::Over => "The dungeon wins",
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
    }

    fn fill(&mut self, theme: Theme, players: usize) {
        self.theme = theme;
        self.columns = COLUMNS[self.dice.roll(2) as usize];
        self.creatures.clear();
        self.prizes.clear();
        let beside = |side: &f32| side.abs() * SIGHT * (COLUMN + DESIGN_EYE.z);
        let mut lanes = LANES.to_vec();
        lanes.retain(|side| (beside(side) - self.columns).abs() >= CLEARANCE);
        self.dice.shuffle(&mut lanes);
        let mut left = strength(self.room, players);
        if theme == Theme::Treasury {
            // Nothing else stands on the lane of a chest, because it would walk through it.
            let third = [Kind::Mimic, Kind::Chest][self.dice.roll(2) as usize];
            for kind in [Kind::Mimic, Kind::Chest, third] {
                let side = lanes.pop().expect("columns leave five lanes");
                self.creatures.push(Creature::new(kind, side, CHEST));
                left = left.saturating_sub(kind.effort());
            }
        }
        let mut places: Vec<_> = lanes
            .iter()
            .flat_map(|side| [(*side, 0), (*side, 1)])
            .collect();
        self.dice.shuffle(&mut places);
        while left > 0 && self.creatures.len() < CROWD {
            let kind = theme.draw(&mut self.dice);
            let place = if kind == Kind::Bat {
                // Bats fly above the others.
                let lane = LANES[self.dice.roll(LANES.len() as u32) as usize];
                Some((lane, 8.0 + self.dice.roll(3) as f32))
            } else {
                let homes = if kind == Kind::Spider { WEBS } else { HOMES };
                places.pop().map(|(side, row)| (side, homes[row]))
            };
            let Some((side, home)) = place else { break };
            self.creatures.push(Creature::new(kind, side, home));
            left = left.saturating_sub(kind.effort());
        }
        self.dice.shuffle(&mut self.creatures);
        let gap = 3.2 - 0.4 * self.room as f32;
        let sleepers = self.creatures.iter_mut();
        let sleepers = sleepers.filter(|creature| creature.kind != Kind::Chest);
        for (index, creature) in sleepers.enumerate() {
            creature.wakes = 3.0 + gap * index as f32;
        }
        // A large group fills the room, and then its creatures take more hits.
        let fighters = self.creatures.iter_mut();
        let mut fighters: Vec<_> = fighters.filter(|creature| creature.alive()).collect();
        let count = fighters.len();
        for extra in 0..left as usize {
            fighters[extra % count].hits += 1;
        }
        self.effort = self.creatures.iter().map(Creature::effort).sum();
        self.rest = 0.0;
        self.doors = if self.room + 1 == ROOMS {
            vec![None]
        } else {
            let mut themes = Theme::ALL.to_vec();
            themes.retain(|other| *other != theme);
            self.dice.shuffle(&mut themes);
            themes.into_iter().take(2).map(Some).collect()
        };
    }

    /// `players` is the number of people who can shoot now. The rooms ahead follow it.
    pub(crate) fn advance(&mut self, seconds: f32, players: usize) -> Vec<Event> {
        let mut events = Vec::new();
        self.started = true;
        self.since += seconds;
        self.clock += seconds;
        self.group.heal(seconds);
        for creature in &mut self.creatures {
            creature.since += seconds;
        }
        match self.stage {
            Stage::Fighting => {
                self.stir(seconds, players, &mut events);
                let calm =
                    |c: &Creature| c.kind == Kind::Chest || c.act == Act::Dying && c.since > 1.0;
                if self.group.hearts == 0 {
                    self.begin(Stage::Lost);
                    events.push(Event::Lost);
                } else if self.creatures.iter().all(calm) {
                    let mut prizes = Prize::ALL.to_vec();
                    prizes.retain(|prize| prize.helps(&self.group));
                    self.dice.shuffle(&mut prizes);
                    prizes.truncate(3);
                    self.prizes = prizes;
                    self.begin(Stage::Prizes);
                    events.push(Event::Cleared);
                }
            }
            Stage::Leaving(door) if self.since >= OPEN + GLIDE => {
                self.room += 1;
                self.started = false;
                if let Some(theme) = self.doors[door] {
                    self.fill(theme, players);
                    self.begin(Stage::Fighting);
                } else {
                    self.creatures.clear();
                    let group = std::mem::take(&mut self.group);
                    self.fight = Some(Fight::new(self.dice.roll(u32::MAX), group));
                    self.begin(Stage::Jailer);
                }
                events.push(Event::Entered);
            }
            Stage::Lost if self.since >= PAUSE => {
                self.begin(Stage::Over);
                events.push(Event::Finished);
            }
            _ => {}
        }
        events
    }

    /// Moves the creatures, and lets them attack one after another.
    fn stir(&mut self, seconds: f32, players: usize, events: &mut Vec<Event>) {
        if !self.creatures.iter().any(Creature::awake) {
            // Nobody waits for the next one in an empty room.
            let next = self
                .creatures
                .iter_mut()
                .filter(|creature| creature.alive())
                .min_by(|a, b| a.wakes.total_cmp(&b.wakes));
            if let Some(next) = next {
                next.wakes = next.wakes.min(self.since.max(1.5) + 0.5);
            }
        }
        let pause = self.pause();
        self.rest -= seconds;
        for id in 0..self.creatures.len() {
            let blocked = self.blocked(id);
            let creature = &mut self.creatures[id];
            let (kind, attack) = (creature.kind, creature.kind.attack());
            match creature.act {
                Act::Dormant if self.since >= creature.wakes => creature.begin(Act::Waking),
                Act::Waking if creature.since >= kind.waking() => creature.begin(Act::Coming),
                Act::Coming if creature.away <= kind.near() => creature.begin(Act::Ready),
                Act::Coming if !blocked => {
                    let hops = matches!(kind, Kind::Slime | Kind::Slimelet);
                    let flies = (0.15..0.57).contains(&(creature.since % attack.seconds));
                    if !hops || flies {
                        let away = creature.away - kind.speed() * seconds;
                        creature.away = away.max(kind.near());
                    }
                }
                Act::Threatening if creature.since >= WARNING - attack.hit => {
                    creature.begin(Act::Striking);
                }
                Act::Striking if !creature.struck && creature.since >= attack.hit => {
                    creature.struck = true;
                    self.rest = pause;
                    if self.group.hearts > 0 {
                        self.group.hurt();
                        events.push(Event::Hurt(id));
                    }
                }
                Act::Striking if creature.since >= attack.seconds => creature.begin(Act::Coming),
                Act::Reeling if creature.since < RECOIL => {
                    creature.away = (creature.away + RECOIL_SPEED * seconds).min(creature.home);
                }
                Act::Reeling if creature.since >= REEL => creature.begin(Act::Coming),
                _ => {}
            }
        }
        if self.rest <= 0.0 && self.threats().count() < players.clamp(1, THREATS) {
            let ready = self.creatures.iter_mut().filter(|c| c.act == Act::Ready);
            if let Some(next) = ready.max_by(|a, b| a.since.total_cmp(&b.since)) {
                next.begin(Act::Threatening);
                self.rest = pause;
            }
        }
    }

    /// Seconds between two attacks.
    fn pause(&self) -> f32 {
        REST - HURRY * self.room as f32
    }

    /// Another creature stands in the way.
    fn blocked(&self, id: usize) -> bool {
        let me = &self.creatures[id];
        me.kind != Kind::Bat
            && self.creatures.iter().any(|other| {
                let (ahead, beside) = (me.away - other.away, me.at().x - other.at().x);
                let stands = other.alive() && other.kind != Kind::Bat && other.perched() < 1.0;
                stands && ahead > 0.0 && ahead < 1.1 && beside.abs() < 0.5
            })
    }

    pub(crate) fn shoot(&mut self, by: Shooter, aimed: Option<Aimed>) -> Vec<Event> {
        if self.clock < GRACE || self.group.hearts == 0 {
            return Vec::new();
        }
        if let Some(Aimed::Creature { id, .. }) = aimed
            && let chest = &mut self.creatures[id]
            && (chest.kind, chest.act) == (Kind::Chest, Act::Dormant)
        {
            chest.begin(Act::Opened);
            self.group.count(by, 200);
            return vec![Event::Opened { by, points: 200 }];
        }
        match (self.stage, aimed) {
            (Stage::Fighting, aimed) => self.hit(by, aimed),
            (Stage::Prizes, Some(Aimed::Prize(index))) if self.offers() => {
                self.take(by, self.prizes[index]);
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

    fn hit(&mut self, by: Shooter, aimed: Option<Aimed>) -> Vec<Event> {
        let target = match aimed {
            Some(Aimed::Creature { id, shield }) if self.creatures[id].alive() => (id, shield),
            _ => {
                self.group.count(by, 0);
                return vec![Event::Missed];
            }
        };
        let (id, shield) = target;
        let pause = self.pause();
        let creature = &mut self.creatures[id];
        if creature.act == Act::Dormant {
            creature.begin(Act::Waking);
        }
        if shield {
            self.group.count(by, 0);
            return vec![Event::Clang(id)];
        }
        let threatened = creature.warning().is_some();
        creature.hits = creature.hits.saturating_sub(self.group.power);
        let killed = creature.hits == 0;
        let points = 25 + if killed { 50 } else { 0 } + if threatened { 25 } else { 0 };
        let mut events = vec![Event::Hit { by, id, points }];
        if threatened {
            events.push(Event::Stopped { by });
            self.rest = pause;
        }
        if killed {
            creature.begin(Act::Dying);
            events.push(Event::Killed(id));
            if creature.kind == Kind::Slime {
                let (side, away) = (creature.side, creature.away);
                // Halves that would meet a column stay on the lane, one behind the other.
                let (step, behind) = if away > COLUMN - 1.0 {
                    (0.03, 0.5)
                } else {
                    (0.1, 0.0)
                };
                for (side, away) in [(side - step, away), (side + step, away + behind)] {
                    let mut half = Creature::new(Kind::Slimelet, side, away);
                    // Room to step back.
                    half.home = away + 1.0;
                    half.begin(Act::Coming);
                    self.creatures.push(half);
                }
            }
        } else if threatened {
            creature.begin(Act::Reeling);
        }
        self.group.count(by, points);
        events
    }

    fn take(&mut self, by: Shooter, prize: Prize) {
        let group = &mut self.group;
        match prize {
            Prize::Heart => {
                group.most += 1;
                group.hearts += 1;
            }
            Prize::Potion => group.hearts = (group.hearts + POTION).min(group.most),
            Prize::Key => group.keys += 1,
            Prize::Scroll => group.power += 1,
            Prize::Coin => {
                Score::of(&mut group.scores, by);
                for score in &mut group.scores {
                    score.points += COIN;
                }
            }
        }
    }
}

/// Hits that the creatures of a room take together.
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

    use super::super::sounds::tests::clips;
    use super::*;

    const ONE: Shooter = Shooter::Tracker([1; 6]);
    const FRAME: f32 = 1.0 / 60.0;

    /// Advances until the jailer or the end, with one shot every `pace` seconds at what `aim`
    /// chooses, and checks each frame.
    fn play(
        seed: u32,
        players: usize,
        pace: f32,
        aim: impl Fn(&Run) -> Option<Aimed>,
        check: impl Fn(&Run),
    ) -> (Run, String) {
        let mut run = Run::new(seed, players);
        let mut log = String::new();
        let mut next = 2.0;
        let _ = writeln!(log, "  0.0 {}", room(&run));
        while !matches!(run.stage, Stage::Jailer | Stage::Over) {
            assert!(run.clock < 600.0, "seed {seed} never ends: {run:?}");
            let mut events = run.advance(FRAME, players);
            if run.clock >= next {
                next += pace;
                events.extend(run.shoot(ONE, aim(&run)));
            }
            check(&run);
            for event in events {
                let line = match event {
                    Event::Hurt(id) => format!("{:?} hurts", run.creatures[id].kind),
                    Event::Took(index) => format!("{:?} of {:?}", run.prizes[index], run.prizes),
                    Event::Entered if run.stage == Stage::Fighting => room(&run),
                    Event::Cleared | Event::Entered | Event::Lost => format!("{event:?}"),
                    _ => continue,
                };
                let _ = writeln!(log, "{:5.1} {line}", run.clock);
            }
        }
        let group = run.group();
        let points: u32 = group.scores.iter().map(|score| score.points).sum();
        let _ = writeln!(
            log,
            "{} of {} hearts, {points} points",
            group.hearts, group.most
        );
        (run, log)
    }

    fn room(run: &Run) -> String {
        let kinds: Vec<_> = run.creatures.iter().map(|creature| creature.kind).collect();
        format!("{:?} {kinds:?}", run.theme)
    }

    /// Stops attacks, then shoots the nearest creature, and takes the first prize and door.
    fn careful(run: &Run) -> Option<Aimed> {
        let nearest = run
            .creatures
            .iter()
            .enumerate()
            .filter(|(_, creature)| creature.alive())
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
        let (run, log) = play(7, 1, 0.9, careful, |_| {});
        assert_eq!((run.stage, run.room), (Stage::Jailer, ROOMS));
        expect![[r#"
              0.0 Treasury [Chest, Mimic, Mimic]
              9.3 Cleared
             11.0 Scroll of [Scroll, Coin, Heart]
             15.1 Cellar [Slime, Bat, Slime, Slime]
             24.6 Cleared
             26.3 Coin of [Coin, Key, Scroll]
             30.4 Crypt [Skeleton, Skeleton, Skeleton, Spider, Spider]
             38.1 Cleared
             39.8 Coin of [Coin, Heart, Key]
             43.9 Nest [Spider, Spider, Bat, Spider, Spider, Bat, Bat, Bat, Spider, Bat, Bat, Spider]
             57.0 Cleared
             58.7 Coin of [Coin, Scroll, Heart]
             62.8 Entered
            5 of 5 hearts, 3350 points
        "#]].assert_eq(&log);
    }

    #[test]
    fn a_run_ends_when_nobody_shoots() {
        let (run, log) = play(3, 1, f32::INFINITY, |_| None, |_| {});
        assert_eq!((run.stage, run.room), (Stage::Over, 0));
        expect![[r#"
              0.0 Treasury [Skeleton, Mimic, Chest, Chest]
              6.9 Skeleton hurts
             10.8 Skeleton hurts
             14.6 Mimic hurts
             18.4 Skeleton hurts
             22.3 Mimic hurts
             22.3 Lost
            0 of 5 hearts, 0 points
        "#]]
        .assert_eq(&log);
    }

    #[test]
    fn every_seed_and_group_makes_rooms_that_can_be_played() {
        for seed in 0..60 {
            for players in [1, 2, 4, 9] {
                let check = |run: &Run| {
                    assert!(run.threats().count() <= players.min(THREATS), "seed {seed}");
                    for creature in run.creatures.iter().filter(|c| c.alive()) {
                        let at = creature.at();
                        let context = format!("seed {seed}, {players} players: {creature:?}");
                        let edge = SIGHT * (DESIGN_EYE.z - at.z);
                        assert!(at.x.abs() < edge * 0.9, "off the screen: {context}");
                        if creature.kind != Kind::Bat {
                            let column = Vec3::new(run.columns, at.y, -COLUMN);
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
                let (run, _) = play(seed, players, 0.8 / players as f32, careful, check);
                assert_eq!(run.stage, Stage::Jailer, "seed {seed}, {players} players");
                assert!(run.clock < 300.0, "seed {seed} takes {} s", run.clock);
            }
        }
    }

    #[test]
    fn a_full_room_is_still_stronger_for_a_larger_group() {
        for seed in 0..60 {
            for players in [1, 2, 4, 9] {
                let mut run = Run::new(seed, players);
                run.room = ROOMS - 1;
                run.fill(run.theme, players);
                let (got, want) = (run.effort, strength(run.room, players));
                let context = format!("seed {seed}, {players} players, {:?}", run.theme);
                assert!(
                    (want..want + 4).contains(&got),
                    "{got}, not {want}: {context}"
                );
                assert!(run.creatures.len() <= CROWD, "{context}");
            }
        }
    }

    #[test]
    fn prizes_differ_and_always_help() {
        for seed in 0..200 {
            let mut run = Run::new(seed, 1);
            for _ in 0..ROOMS {
                run.creatures.clear();
                run.advance(FRAME, 1);
                assert_eq!(run.stage, Stage::Prizes);
                let prizes = run.prizes.clone();
                assert_eq!(prizes.len(), 3, "seed {seed}: {prizes:?}");
                for (index, prize) in prizes.iter().enumerate() {
                    assert!(prize.helps(&run.group), "seed {seed}: {prize:?}");
                    assert!(!prizes[..index].contains(prize), "seed {seed}: {prizes:?}");
                }
                run.advance(RISE, 1);
                run.shoot(ONE, Some(Aimed::Prize(run.dice.clone().roll(3) as usize)));
                run.advance(SINK, 1);
                run.shoot(ONE, Some(Aimed::Door(0)));
                run.advance(OPEN + GLIDE, 1);
            }
            assert_eq!(run.stage, Stage::Jailer);
        }
    }

    /// A room with one creature that is about to attack.
    fn facing(kind: Kind) -> Run {
        let mut run = Run::new(1, 1);
        run.advance(GRACE, 1);
        run.creatures = vec![Creature::new(kind, 0.0, kind.near())];
        run.creatures[0].begin(Act::Threatening);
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
            let events = run.shoot(ONE, BODY);
            assert_eq!(events.contains(&Event::Stopped { by: ONE }), !late);
            assert_eq!(run.creatures[0].act == Act::Reeling, !late);
        }
    }

    #[test]
    fn a_shield_stops_a_shot_and_not_an_attack() {
        let mut run = facing(Kind::Skeleton);
        let shield = Some(Aimed::Creature {
            id: 0,
            shield: true,
        });
        assert_eq!(run.shoot(ONE, shield), [Event::Clang(0)]);
        assert_eq!(run.creatures[0].act, Act::Threatening);
        assert_eq!(run.creatures[0].hits, Kind::Skeleton.hits());
    }

    #[test]
    fn a_slime_splits_and_the_room_is_clear_only_after_both_halves() {
        let mut run = facing(Kind::Slime);
        run.shoot(ONE, BODY);
        run.shoot(ONE, BODY);
        assert_eq!(run.creatures.len(), 3);
        for id in [1, 2] {
            assert_eq!(run.advance(2.0, 1), []);
            assert_eq!(run.stage, Stage::Fighting);
            run.shoot(ONE, Some(Aimed::Creature { id, shield: false }));
        }
        assert_eq!(run.advance(1.1, 1), [Event::Cleared]);
    }

    #[test]
    fn a_chest_opens_once_and_does_not_hold_up_the_group() {
        let mut run = facing(Kind::Chest);
        run.creatures[0] = Creature::new(Kind::Chest, 0.0, CHEST);
        assert_eq!(run.advance(FRAME, 1), [Event::Cleared]);
        let opened = Event::Opened {
            by: ONE,
            points: 200,
        };
        assert_eq!(run.shoot(ONE, BODY), [opened]);
        assert_eq!(run.shoot(ONE, BODY), [Event::Missed]);
    }

    #[test]
    fn a_shot_before_the_prizes_are_up_takes_nothing() {
        let mut run = facing(Kind::Bat);
        run.shoot(ONE, BODY);
        run.advance(1.1, 1);
        assert_eq!(run.stage, Stage::Prizes);
        assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0))), [Event::Missed]);
        run.advance(RISE, 1);
        assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0))), [Event::Took(0)]);
        assert_eq!(run.shoot(ONE, Some(Aimed::Door(0))), [Event::Missed]);
        assert_eq!(run.group.scores[0].shots, 1);
    }

    #[test]
    fn the_jailer_meets_what_the_group_carries() {
        let mut run = facing(Kind::Bat);
        run.group.hearts = 2;
        run.doors = vec![None];
        for prize in [Prize::Heart, Prize::Key, Prize::Scroll] {
            run.take(ONE, prize);
        }
        run.begin(Stage::Leaving(0));
        assert_eq!(run.advance(OPEN + GLIDE, 1), [Event::Entered]);
        let group = run.group();
        assert_eq!((group.hearts, group.most), (3, 6));
        assert_eq!((group.keys, group.power), (1, 2));
    }

    #[test]
    fn acts_last_as_long_as_their_clips() {
        for kind in [
            Kind::Spider,
            Kind::Bat,
            Kind::Slime,
            Kind::Skeleton,
            Kind::Mimic,
        ] {
            let clips = clips(kind.file());
            let attack = kind.attack();
            let mut timed = vec![("die", kind.dying())];
            if kind != Kind::Bat {
                timed.push((attack.clip, attack.seconds));
            }
            if kind == Kind::Mimic {
                timed.push(("wake", kind.waking()));
            }
            for (name, seconds) in timed {
                let (_, long) = clips.iter().find(|clip| clip.0 == name).unwrap();
                let off = (seconds - *long as f32).abs();
                assert!(off < 0.03, "{name} of {kind:?} is {off} s off its clip");
            }
            for act in [
                Act::Dormant,
                Act::Waking,
                Act::Coming,
                Act::Ready,
                Act::Striking,
                Act::Reeling,
                Act::Dying,
            ] {
                let mut creature = Creature::new(kind, 0.0, 5.0);
                creature.act = act;
                let (name, ..) = creature.clip();
                assert!(clips.iter().any(|clip| clip.0 == name), "{kind:?} {act:?}");
            }
        }
    }
}
