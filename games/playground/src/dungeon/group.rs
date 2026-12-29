//! What the players carry from room to room, up to the last one.

use crate::players::{LATEST, Shooter};
use crate::rules::Score;

const HEARTS: u32 = 5;
/// How much slower attacks get with a lost heart, and how much faster with a room without one.
const SLOWER: f32 = 1.2;
const FASTER: f32 = 0.8;
const PACE: [f32; 2] = [0.7, 1.8];
/// Seconds in which the mark of a lost heart fades.
pub(super) const WOUND: f32 = 0.6;

#[derive(Debug, Clone)]
pub(crate) struct Group {
    pub(crate) hearts: u32,
    /// Hearts when nobody is hurt.
    pub(crate) most: u32,
    /// Hits that one shot counts for.
    pub(super) power: u32,
    /// Locks of the jailer that open by themselves.
    pub(super) keys: u32,
    /// Prizes that widened the gun lights.
    pub(super) light: u32,
    /// The times of the attacks, as a multiple of the normal ones. It follows how well the group
    /// plays, so that beginners reach the later rooms and good players have to
    /// hurry. The hits that enemies take are divided by it.
    pub(super) pace: f32,
    /// The pace before the last lost heart, for a stop that is reported late.
    pub(super) before: f32,
    /// Fades from 1 to 0 after the group lost a heart.
    pub(crate) wound: f32,
    pub(crate) scores: Vec<Score>,
}

impl Default for Group {
    fn default() -> Self {
        Self {
            hearts: HEARTS,
            most: HEARTS,
            power: 1,
            keys: 0,
            light: 0,
            pace: 1.0,
            before: 1.0,
            wound: 0.0,
            scores: Vec::new(),
        }
    }
}

impl Group {
    /// The width of the gun lights, as a multiple of the normal one.
    pub(super) const fn beam(&self) -> f32 {
        1.0 + 0.3 * self.light as f32
    }

    pub(super) fn heal(&mut self, seconds: f32) {
        self.wound = (self.wound - seconds / WOUND).max(0.0);
    }

    pub(super) fn hurt(&mut self) {
        self.hearts = self.hearts.saturating_sub(1);
        self.wound = 1.0;
        self.before = self.pace;
        self.pace = (self.pace * SLOWER).min(PACE[1]);
    }

    /// Gives back a heart and the pace, after a report shows that a shot stopped the attack in time.
    pub(super) fn spare(&mut self) {
        self.hearts = (self.hearts + 1).min(self.most);
        self.wound = 0.0;
        self.pace = self.before;
    }

    /// The group cleared a room without losing a heart.
    pub(super) fn hurry(&mut self) {
        self.pace = (self.pace * FASTER).max(PACE[0]);
    }

    /// Hits that stop the attack of a strong enemy. Everyone in the group shoots once, and one of them
    /// twice. A slow pace asks for fewer, but a fast one never for more, because it leaves less time.
    pub(super) fn guard(&self, players: usize) -> u32 {
        let hits = players.max(1) as u32 + 1;
        self.scaled(hits).min(hits)
    }

    /// The hits that an enemy takes from this group, from those at the normal pace.
    pub(super) fn scaled(&self, hits: u32) -> u32 {
        (hits as f32 / self.pace).round().max(1.0) as u32
    }

    /// The last heart is gone, and no shot from before that can still be reported.
    pub(super) fn fallen(&self) -> bool {
        self.hearts == 0 && self.wound <= 1.0 - LATEST / WOUND
    }

    /// Counts a shot. One without points is a miss.
    pub(super) fn count(&mut self, by: Shooter, points: u32) {
        Score::of(&mut self.scores, by).count(points);
    }
}
