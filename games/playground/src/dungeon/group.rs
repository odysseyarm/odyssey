//! What the players carry from room to room, up to the last one.

use crate::players::{LATEST, Shooter};
use crate::rules::Score;

const HEARTS: u32 = 5;
/// Seconds in which the mark of a lost heart fades.
const WOUND: f32 = 0.6;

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
    }

    /// Gives back a heart, after a report shows that a shot stopped the attack in time.
    pub(super) fn spare(&mut self) {
        self.hearts = (self.hearts + 1).min(self.most);
        self.wound = 0.0;
    }

    /// The last heart is gone, and no shot from before that can still be reported.
    pub(super) fn fallen(&self) -> bool {
        self.hearts == 0 && self.wound <= 1.0 - LATEST / WOUND
    }

    /// Counts a shot. One without points is a miss.
    pub(super) fn count(&mut self, by: Shooter, points: u32) {
        let score = Score::of(&mut self.scores, by);
        score.shots += 1;
        if points > 0 {
            score.points += points;
            score.hits += 1;
            score.streak += 1;
            score.best_streak = score.best_streak.max(score.streak);
        } else {
            score.streak = 0;
        }
    }
}
