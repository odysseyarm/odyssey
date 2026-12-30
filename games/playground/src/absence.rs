//! Stops the clock of a game while nobody can play it, so that nobody loses a run to an empty battery.

use bevy::prelude::*;

use crate::game::Screen;
use crate::players::Hub;
use crate::settings::Settings;

/// Seconds without a player after which a game ends. Starting value.
const LONGEST: f32 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    Runs,
    Stands,
    /// Nobody came back.
    Over,
}

/// The time since somebody could play.
#[derive(Default)]
pub(crate) struct Absence {
    seconds: f32,
}

impl Absence {
    fn advance(&mut self, seconds: f32, anyone: bool) -> Clock {
        if anyone {
            self.seconds = 0.0;
            return Clock::Runs;
        }
        self.seconds += seconds;
        if self.seconds < LONGEST {
            Clock::Stands
        } else {
            Clock::Over
        }
    }
}

/// The rules and the scenes of all games follow the virtual time, so they stop together.
pub(crate) fn wait_for_players(
    hub: Res<Hub>,
    settings: Res<Settings>,
    screen: Res<State<Screen>>,
    real: Res<Time<Real>>,
    mut time: ResMut<Time<Virtual>>,
    mut absence: Local<Absence>,
    mut next: ResMut<NextState<Screen>>,
) {
    let goes_on = !screen.traits().game || !hub.present(&settings).is_empty();
    match absence.advance(real.delta_secs(), goes_on) {
        Clock::Runs => time.unpause(),
        Clock::Stands => time.pause(),
        Clock::Over => {
            if let Some(back) = screen.back() {
                next.set(back);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_stands_until_somebody_is_back() {
        let mut absence = Absence::default();
        assert_eq!(absence.advance(1.0, true), Clock::Runs);
        for _ in 0..3 {
            assert_eq!(absence.advance(LONGEST - 1.0, false), Clock::Stands);
            assert_eq!(absence.advance(1.0, true), Clock::Runs);
        }
    }

    #[test]
    fn a_game_that_everyone_has_left_ends() {
        let mut absence = Absence::default();
        assert_eq!(absence.advance(LONGEST - 0.1, false), Clock::Stands);
        assert_eq!(absence.advance(0.1, false), Clock::Over);
        assert_eq!(absence.advance(0.1, true), Clock::Runs);
    }
}
