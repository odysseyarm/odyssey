//! Who takes part in a shotgun game, and the shells that they have left.

use crate::players::Shooter;
use crate::rules::Score;

/// Shells each player has for a target, or for a throw.
const SHELLS: u8 = 2;

#[derive(Debug, Clone, Default)]
pub(crate) struct Roster {
    pub(crate) scores: Vec<Score>,
    /// Everyone who has been present, in the order they joined.
    players: Vec<Shooter>,
    fired: Vec<(Shooter, u8)>,
}

impl Roster {
    pub(super) fn join(&mut self, present: &[Shooter]) {
        for player in present {
            if !self.players.contains(player) {
                self.players.push(*player);
            }
        }
    }

    pub(crate) fn left(&self, shooter: Shooter) -> u8 {
        let fired = self.fired.iter().find(|(player, _)| *player == shooter);
        SHELLS - fired.map_or(0, |(_, fired)| *fired)
    }

    /// The number a player has on their crosshair and their marks, if there are several players.
    pub(crate) fn number(&self, shooter: Shooter) -> Option<usize> {
        let index = self.players.iter().position(|player| *player == shooter)?;
        (self.players.len() > 1).then_some(index + 1)
    }

    pub(super) fn fire(&mut self, by: Shooter) {
        match self.fired.iter_mut().find(|(player, _)| *player == by) {
            Some((_, fired)) => *fired += 1,
            None => self.fired.push((by, 1)),
        }
    }

    pub(super) fn reload(&mut self) {
        self.fired.clear();
    }
}
