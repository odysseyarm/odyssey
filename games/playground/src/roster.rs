//! Who takes part in a game, and their scores. Every game has one.

use crate::players::Shooter;
use crate::rules::Score;

#[derive(Debug, Clone, Default)]
pub(crate) struct Roster {
    /// Everyone who has been here, in the order they joined. Nobody is removed, so that nobody gets
    /// another number.
    players: Vec<Shooter>,
    /// Everyone who can shoot now.
    present: Vec<Shooter>,
    /// In the order of the first shots.
    scores: Vec<Score>,
}

impl Roster {
    /// Takes everyone who can shoot now.
    pub(crate) fn join(&mut self, present: &[Shooter]) {
        for player in present {
            self.enter(*player);
        }
        self.present = present.to_vec();
    }

    fn enter(&mut self, player: Shooter) {
        if !self.players.contains(&player) {
            self.players.push(player);
        }
    }

    pub(crate) fn present(&self) -> &[Shooter] {
        &self.present
    }

    /// The number of people to make a game for, also while nobody is here.
    pub(crate) fn size(&self) -> usize {
        self.present.len().max(1)
    }

    /// Whether a player is here or has shot. A tracker that drops out for a moment comes back to its
    /// score, and one that left without a shot was never in the game.
    pub(crate) fn takes_part(&self, player: Shooter) -> bool {
        self.present.contains(&player) || self.score_of(player).is_some()
    }

    /// Everyone who takes part, in the order they joined.
    pub(crate) fn players(&self) -> impl Iterator<Item = Shooter> {
        let players = self.players.iter().copied();
        players.filter(|player| self.takes_part(*player))
    }

    /// Tells players apart when there are several, because colors repeat.
    pub(crate) fn number(&self, player: Shooter) -> Option<usize> {
        let index = self.players.iter().position(|other| *other == player)?;
        (self.players().count() > 1).then_some(index + 1)
    }

    /// Whether everyone who takes part is done, so that the game does not have to wait. Nobody is done
    /// while nobody is here.
    pub(crate) fn all(&self, done: impl Fn(Shooter) -> bool) -> bool {
        !self.present.is_empty() && self.players().all(done)
    }

    pub(crate) fn scores(&self) -> &[Score] {
        &self.scores
    }

    pub(crate) fn scores_mut(&mut self) -> &mut [Score] {
        &mut self.scores
    }

    pub(crate) fn score_of(&self, player: Shooter) -> Option<&Score> {
        self.scores.iter().find(|score| score.shooter == player)
    }

    /// The score of a player, which starts with their first shot.
    pub(crate) fn score(&mut self, player: Shooter) -> &mut Score {
        self.enter(player);
        let index = self.scores.iter().position(|score| score.shooter == player);
        let index = index.unwrap_or_else(|| {
            self.scores.push(Score::new(player));
            self.scores.len() - 1
        });
        &mut self.scores[index]
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use proptest::prelude::*;
    use proptest::sample::subsequence;

    use super::*;

    pub(crate) fn players(count: u8) -> Vec<Shooter> {
        (1..=count).map(|id| Shooter::Tracker([id; 6])).collect()
    }

    #[test]
    fn a_player_who_drops_out_comes_back_to_the_same_place() {
        let everyone = players(5);
        let mut roster = Roster::default();
        roster.join(&everyone);
        roster.score(everyone[0]).count(100);
        let listed = |roster: &Roster| {
            let numbers = roster.players().map(|player| roster.number(player));
            numbers.map(Option::unwrap).collect::<Vec<_>>()
        };
        assert_eq!(listed(&roster), [1, 2, 3, 4, 5]);
        // The first has a score, the second never shot.
        roster.join(&everyone[2..]);
        assert_eq!(listed(&roster), [1, 3, 4, 5]);
        roster.join(&[&everyone[2..], &everyone[..2]].concat());
        assert_eq!(listed(&roster), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_player_who_was_never_joined_by_another_has_no_number() {
        let [one, two] = players(2)[..] else {
            unreachable!()
        };
        let mut roster = Roster::default();
        for present in [one, two, one] {
            roster.join(&[present]);
        }
        assert_eq!(roster.number(one), None);
        roster.score(two).count(0);
        assert_eq!(roster.number(one), Some(1));
    }

    #[test]
    fn a_game_waits_for_everyone_who_takes_part() {
        let [one, two] = players(2)[..] else {
            unreachable!()
        };
        let mut roster = Roster::default();
        assert!(!roster.all(|_| true), "nobody is here");
        roster.join(&[one, two]);
        assert!(!roster.all(|player| player == one));
        // The second player left without a shot.
        roster.join(&[one]);
        assert!(roster.all(|player| player == one));
        roster.score(two).count(0);
        assert!(!roster.all(|player| player == one));
    }

    /// Who is present after each step, in any order, and who shoots then.
    fn steps() -> impl Strategy<Value = Vec<(Vec<Shooter>, Option<Shooter>)>> {
        let present = subsequence(players(5), 0..=5).prop_shuffle();
        let shot = proptest::option::of(proptest::sample::select(players(5)));
        proptest::collection::vec((present, shot), 1..12)
    }

    proptest! {
        /// Trackers drop out and come back in any order.
        #[test]
        fn nobody_is_lost_and_nobody_changes_their_number(steps in steps()) {
            let mut roster = Roster::default();
            let mut shot = Vec::new();
            let mut numbers = [None; 5];
            for (present, by) in steps {
                roster.join(&present);
                if let Some(by) = by {
                    roster.score(by).count(0);
                    shot.push(by);
                }
                let listed: Vec<_> = roster.players().collect();
                for (player, known) in players(5).into_iter().zip(&mut numbers) {
                    let takes_part = present.contains(&player) || shot.contains(&player);
                    let times = listed.iter().filter(|other| **other == player).count();
                    prop_assert_eq!(times, usize::from(takes_part));
                    let number = roster.number(player).filter(|_| takes_part);
                    prop_assert_eq!(number.is_some(), takes_part && listed.len() > 1);
                    if number.is_some() {
                        prop_assert!(known.is_none() || *known == number, "{:?}", player);
                        *known = number;
                    }
                }
                let shown: Vec<_> = listed.iter().map(|player| roster.number(*player)).collect();
                prop_assert!(listed.len() < 2 || shown.is_sorted_by(|a, b| a < b), "{:?}", shown);
            }
        }
    }
}
