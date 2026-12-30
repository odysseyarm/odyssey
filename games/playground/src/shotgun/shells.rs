//! The shells that the players of a shotgun game have left.

use crate::players::Shooter;
use crate::roster::Roster;

/// Shells each player has for a target, or for a throw.
const SHELLS: u8 = 2;

#[derive(Debug, Clone, Default)]
pub(crate) struct Shells {
    fired: Vec<(Shooter, u8)>,
}

impl Shells {
    pub(crate) fn left(&self, shooter: Shooter) -> u8 {
        let fired = self.fired.iter().find(|(player, _)| *player == shooter);
        SHELLS - fired.map_or(0, |(_, fired)| *fired)
    }

    /// Whether nobody has a shell left. Someone who has fired one and dropped out can come back for
    /// the other, but someone who dropped out before the first is not waited for.
    pub(super) fn spent(&self, roster: &Roster) -> bool {
        let here = |player| roster.present().contains(&player);
        roster.all(|player| match self.left(player) {
            0 => true,
            left => left == SHELLS && !here(player),
        })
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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use proptest::sample::subsequence;

    use super::*;
    use crate::roster::tests::players;

    #[test]
    fn a_target_waits_only_for_players_who_can_still_shoot() {
        let [one, two] = players(2)[..] else {
            unreachable!()
        };
        let (mut roster, mut shells) = (Roster::default(), Shells::default());
        roster.join(&[one, two]);
        for by in [one, one, two] {
            roster.score(by).count(1);
            shells.fire(by);
        }
        roster.join(&[one]);
        assert!(!shells.spent(&roster), "one shell of the second is left");
        shells.reload();
        assert!(!shells.spent(&roster));
        for _ in 0..SHELLS {
            shells.fire(one);
        }
        assert!(shells.spent(&roster), "the second is not here");
        roster.join(&[one, two]);
        assert!(!shells.spent(&roster));
    }

    proptest! {
        #[test]
        fn a_target_waits_for_everyone_here_and_for_a_second_shell(
            present in subsequence(players(4), 0..=4),
            earlier in subsequence(players(4), 0..=4),
            fired in proptest::array::uniform4(0..=SHELLS),
        ) {
            let (mut roster, mut shells) = (Roster::default(), Shells::default());
            for by in earlier {
                roster.score(by).count(1);
            }
            for (by, count) in players(4).into_iter().zip(fired) {
                for _ in 0..count {
                    roster.score(by).count(1);
                    shells.fire(by);
                }
            }
            roster.join(&present);
            let waits = players(4).into_iter().zip(fired).any(|(player, count)| {
                count == 1 || count == 0 && present.contains(&player)
            });
            prop_assert_eq!(shells.spent(&roster), !present.is_empty() && !waits);
        }
    }
}
