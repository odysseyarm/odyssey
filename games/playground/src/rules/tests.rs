use std::fmt::Write as _;

use expect_test::expect;

use super::*;
use crate::window::DESIGN_EYE;

const ALL: Rules = Rules {
    reflections: true,
    leaning: true,
};
const ONE: Shooter = Shooter::Tracker([1; 6]);
const TWO: Shooter = Shooter::Tracker([2; 6]);

fn floating(id: u32, slot: usize) -> Target {
    let center = Kind::Float.slots()[slot];
    Target {
        id,
        kind: Kind::Float,
        center,
        radius: 0.1,
        slot,
        leaves_at: 9.0,
    }
}

/// Glass point that shows `target` to a player at `eye`, directly or in the reflection.
fn aim(eye: Vec3, target: Target) -> Vec3 {
    let mut seen = target.center;
    if target.kind == Kind::Mirror {
        seen.y = 2.0 * optics::WATER_Y - seen.y;
    }
    let dir = seen - eye;
    eye + dir * (eye.z / -dir.z)
}

/// Plays 12 s, shooting each target half a second after it appears.
fn play(seed: u32, eye: Vec3) -> String {
    let mut round = Round::new(Mode::Skim, seed, ALL);
    let mut pending: Vec<(f32, Target)> = Vec::new();
    let mut log = String::new();
    while round.clock < 12.0 {
        let mut events = round.advance(1.0 / 60.0);
        if let Some(due) = pending.iter().position(|(at, _)| *at <= round.clock) {
            let (_, target) = pending.remove(due);
            events.extend(round.shoot(ONE, eye, aim(eye, target)).1);
        }
        for event in events {
            let _ = match event {
                Event::Started => writeln!(log, "{:5.2} start", round.clock),
                Event::Appeared(t) => {
                    pending.push((round.clock + 0.5, t));
                    writeln!(log, "{:5.2} {:?} {} appears", round.clock, t.kind, t.id)
                }
                Event::Left(t) => {
                    writeln!(log, "{:5.2} {:?} {} leaves", round.clock, t.kind, t.id)
                }
                Event::Hit {
                    target: t,
                    points,
                    skips,
                    ..
                } => {
                    writeln!(
                        log,
                        "{:5.2} hit {:?} {}, {skips} skips, +{points}",
                        round.clock, t.kind, t.id
                    )
                }
                Event::Missed { .. } => writeln!(log, "{:5.2} miss", round.clock),
                Event::WrongPlate { .. } => writeln!(log, "{:5.2} wrong plate", round.clock),
                Event::Marked { ring, .. } => writeln!(log, "{:5.2} ring {ring}", round.clock),
                Event::Finished => writeln!(log, "{:5.2} finished", round.clock),
            };
        }
    }
    let score = *round.score(ONE);
    let _ = writeln!(
        log,
        "score {}, accuracy {}%",
        score.points,
        score.accuracy()
    );
    log
}

#[test]
fn a_player_who_stands_still_cannot_hit_lean_targets() {
    expect![[r#"
             0.02 start
             0.02 Float 0 appears
             0.52 hit Float 0, 0 skips, +100
             1.62 Lean 1 appears
             2.13 miss
             3.18 Lean 2 appears
             3.70 miss
             4.73 Float 3 appears
             5.23 hit Float 3, 0 skips, +100
             6.27 Float 4 appears
             6.60 Lean 1 leaves
             6.77 hit Float 4, 0 skips, +100
             7.77 Float 5 appears
             8.18 Lean 2 leaves
             8.28 hit Float 5, 0 skips, +100
             9.25 Float 6 appears
             9.77 hit Float 6, 0 skips, +200
            10.72 Mirror 7 appears
            11.23 hit Mirror 7, 1 skips, +800
            score 1400, accuracy 75%
        "#]]
    .assert_eq(&play(7, DESIGN_EYE));
}

#[test]
fn a_player_who_leans_hits_lean_targets() {
    expect![[r#"
             0.02 start
             0.02 Float 0 appears
             0.52 hit Float 0, 0 skips, +100
             1.62 Lean 1 appears
             2.13 hit Lean 1, 0 skips, +200
             3.18 Lean 2 appears
             3.70 hit Lean 2, 0 skips, +200
             4.73 Float 3 appears
             5.23 hit Float 3, 0 skips, +200
             6.27 Float 4 appears
             6.77 miss
             7.77 Float 5 appears
             8.28 hit Float 5, 0 skips, +100
             9.25 Float 6 appears
             9.77 hit Float 6, 0 skips, +100
            10.72 Mirror 7 appears
            11.23 hit Mirror 7, 1 skips, +400
            11.27 Float 4 leaves
            score 1300, accuracy 87%
        "#]]
    .assert_eq(&play(7, DESIGN_EYE + Vec3::X * 0.32));
}

#[test]
fn mirror_targets_are_hidden_from_a_direct_shot() {
    for &center in Kind::Mirror.slots() {
        let dir = center - DESIGN_EYE;
        let glass = DESIGN_EYE + dir * (DESIGN_EYE.z / -dir.z);
        let mut round = Round::new(Mode::Skim, 1, ALL);
        round.clock = 1.0;
        round.targets.push(Target {
            id: 0,
            kind: Kind::Mirror,
            center,
            radius: 0.07,
            slot: 0,
            leaves_at: 9.0,
        });
        let direct = round.clone().shoot(ONE, DESIGN_EYE, glass).1;
        assert_eq!(direct, [Event::Missed { by: ONE }]);
        let target = round.targets[0];
        let (path, events) = round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, target));
        assert!(
            matches!(
                events[..],
                [Event::Hit {
                    points: 400,
                    skips: 1,
                    ..
                }]
            ),
            "{path:?}"
        );
    }
}

#[test]
fn targets_nobody_could_see_never_appear() {
    let mut round = Round::new(
        Mode::Skim,
        3,
        Rules {
            reflections: false,
            leaning: false,
        },
    );
    while !round.finished() {
        for event in round.advance(0.1) {
            if let Event::Appeared(target) = event {
                assert!(
                    matches!(target.kind, Kind::Float | Kind::Sunk),
                    "{target:?}"
                );
            }
        }
    }
}

#[test]
fn a_player_joining_takes_lean_targets_away_until_they_leave() {
    let mut round = Round::new(Mode::Skim, 1, ALL);
    round.clock = 1.0;
    round.next_at = 1.5;
    let center = Kind::Lean.slots()[0];
    let lean = Target {
        id: 0,
        kind: Kind::Lean,
        center,
        radius: 0.1,
        slot: 0,
        leaves_at: 9.0,
    };
    round.targets.push(lean);
    assert!(round.advance(0.1).is_empty());
    round.rules.leaning = false;
    assert_eq!(round.advance(0.1), [Event::Left(lean)]);
    let mut lean_seen = |leaning, until: f32| {
        round.rules.leaning = leaning;
        let mut seen = false;
        while round.clock < until {
            seen |= round
                .advance(0.1)
                .iter()
                .any(|event| matches!(event, Event::Appeared(t) if t.kind == Kind::Lean));
        }
        seen
    };
    assert!(!lean_seen(false, 25.0));
    assert!(lean_seen(true, 55.0));
}

#[test]
fn one_player_missing_keeps_the_streak_of_another() {
    let mut round = Round::new(Mode::Skim, 1, ALL);
    round.clock = 1.0;
    round.targets = vec![floating(0, 0), floating(1, 1)];
    let [first, second] = [round.targets[0], round.targets[1]];
    round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, first));
    round.shoot(TWO, DESIGN_EYE, Vec3::new(0.0, 0.44, 0.0));
    round.shoot(ONE, DESIGN_EYE, aim(DESIGN_EYE, second));
    assert_eq!((round.score(ONE).streak, round.score(ONE).points), (2, 200));
    assert_eq!((round.score(TWO).shots, round.score(TWO).hits), (1, 0));
}

#[test]
fn only_the_first_of_two_shots_takes_a_target() {
    let mut round = Round::new(Mode::Skim, 1, ALL);
    round.clock = 1.0;
    round.targets = vec![floating(0, 1)];
    let glass = aim(DESIGN_EYE, round.targets[0]);
    let first = round.shoot(TWO, DESIGN_EYE, glass).1;
    assert!(
        matches!(first[..], [Event::Hit { by: TWO, .. }]),
        "{first:?}"
    );
    assert_eq!(
        round.shoot(ONE, DESIGN_EYE, glass).1,
        [Event::Missed { by: ONE }]
    );
}

#[test]
fn a_round_ends_once_and_clears_its_targets() {
    let mut round = Round::new(Mode::Skim, 5, ALL);
    let mut finishes = 0;
    for _ in 0..80 {
        finishes += round
            .advance(1.0)
            .iter()
            .filter(|e| **e == Event::Finished)
            .count();
    }
    assert_eq!((finishes, round.targets.len()), (1, 0));
}

/// Shoots `out` radii right of the center of a plate.
fn at_plate(round: &mut Round, by: Shooter, plate: usize, out: f32) -> Option<Event> {
    let mut seen = round.targets[plate];
    seen.center.x += seen.radius * out;
    let events = round.shoot(by, DESIGN_EYE, aim(DESIGN_EYE, seen)).1;
    events.first().copied()
}

fn steady(players: &[Shooter]) -> Round {
    let mut round = Round::new(Mode::Steady, 1, ALL);
    assert_eq!(
        round.seat(players.to_vec(), 16.0 / 9.0, None).len(),
        players.len()
    );
    round.advance(COUNTDOWN);
    round
}

#[test]
fn steady_scores_rings_and_ends_when_everyone_has_shot() {
    let mut round = steady(&[ONE, TWO]);
    for (out, points) in [(0.0, 10), (0.15, 9), (0.95, 1), (1.05, 0)] {
        let ring = match at_plate(&mut round, ONE, 0, out) {
            Some(Event::Marked { ring, .. }) => ring,
            Some(Event::Missed { .. }) => 0,
            other => panic!("{out}: {other:?}"),
        };
        assert_eq!(ring, points, "{out}");
    }
    for _ in 4..STEADY_SHOTS {
        at_plate(&mut round, ONE, 0, 0.0);
    }
    assert_eq!(at_plate(&mut round, ONE, 0, 0.0), None);
    assert_eq!((round.score(ONE).shots, round.score(ONE).points), (10, 80));
    round.advance(STEADY_PAUSE + 1.0);
    assert!(!round.finished(), "the second player has not shot");
    for _ in 0..STEADY_SHOTS {
        at_plate(&mut round, TWO, 1, 0.5);
    }
    assert!(round.winners().is_empty());
    round.advance(0.1);
    assert_eq!(round.winners(), [ONE]);
    let plates = round.targets.clone();
    let events = round.advance(STEADY_PAUSE + 0.1);
    assert_eq!(
        events,
        [
            Event::Left(plates[0]),
            Event::Left(plates[1]),
            Event::Finished
        ]
    );
    assert!(round.advance(1.0).is_empty());
}

#[test]
fn steady_waits_for_a_player_who_drops_out() {
    let mut round = steady(&[ONE, TWO]);
    at_plate(&mut round, TWO, 1, 0.0);
    for _ in 0..STEADY_SHOTS {
        at_plate(&mut round, ONE, 0, 0.5);
    }
    round.seat(vec![ONE], 16.0 / 9.0, None);
    round.advance(1.0);
    assert_eq!(round.over, None);
    round.seat(vec![ONE, TWO], 16.0 / 9.0, None);
    for _ in 1..STEADY_SHOTS {
        at_plate(&mut round, TWO, 1, 0.0);
    }
    round.advance(1.0);
    assert_eq!(round.winners(), [TWO]);
}

#[test]
fn someone_who_joins_an_empty_round_gets_a_plate_and_the_time_to_shoot() {
    let mut round = steady(&[]);
    round.advance(STEADY_IDLE - 1.0);
    assert!(round.plates().is_empty());
    round.seat(vec![ONE], 16.0 / 9.0, None);
    at_plate(&mut round, ONE, 0, 0.0);
    assert_eq!(round.shots(ONE), 1);
    round.advance(STEADY_IDLE - 1.0);
    assert_eq!(round.over, None);
}

#[test]
fn a_player_who_drops_out_is_still_alone() {
    let mut round = steady(&[ONE]);
    round.seat(vec![TWO], 16.0 / 9.0, None);
    round.seat(vec![ONE], 16.0 / 9.0, None);
    assert_eq!(round.number(ONE), None);
    for _ in 0..STEADY_SHOTS {
        at_plate(&mut round, ONE, 0, 0.0);
    }
    round.advance(0.1);
    assert!(round.over.is_some());
    assert!(round.winners().is_empty());
}

#[test]
fn a_shot_on_the_wrong_plate_costs_nothing() {
    let mut round = steady(&[ONE, TWO]);
    let wrong = at_plate(&mut round, ONE, 1, 0.0);
    assert_eq!(wrong, Some(Event::WrongPlate { by: ONE }));
    assert_eq!(round.shots(ONE), 0);
}

#[test]
fn steady_ends_when_nobody_shoots() {
    let mut round = steady(&[ONE, TWO]);
    round.advance(15.0);
    at_plate(&mut round, ONE, 0, 0.0);
    round.advance(15.0);
    assert_eq!(round.closing(), None);
    round.advance(6.0);
    assert_eq!(round.closing(), Some(9.0));
    round.advance(9.0);
    assert_eq!(round.winners(), [ONE]);
    assert!(round.advance(STEADY_PAUSE).contains(&Event::Finished));
}

#[test]
fn joining_moves_plates_only_until_the_first_shot() {
    let mut round = Round::new(Mode::Steady, 1, ALL);
    round.seat(vec![ONE], 16.0 / 9.0, None);
    round.advance(COUNTDOWN + 1.0);
    assert_eq!(round.seat(vec![ONE, TWO], 16.0 / 9.0, None).len(), 3);
    assert_eq!(round.plates().len(), 2);
    at_plate(&mut round, ONE, 0, 0.0);
    let late = Shooter::Tracker([3; 6]);
    assert!(
        round
            .seat(vec![ONE, TWO, late], 16.0 / 9.0, None)
            .is_empty()
    );
    let owners: Vec<_> = round.plates().into_iter().map(|p| p.owners).collect();
    assert_eq!(owners, [vec![ONE, late], vec![TWO]]);
    assert_eq!(round.number(late), Some(3));
    round.seat(vec![ONE, TWO], 16.0 / 9.0, None);
    assert_eq!(round.plates()[0].owners, [ONE]);
}

#[test]
fn shots_during_the_countdown_do_not_count() {
    let mut round = Round::new(Mode::Skim, 5, ALL);
    assert!(round.shoot(ONE, DESIGN_EYE, Vec3::ZERO).1.is_empty());
    assert!(round.scores.is_empty());
}
