use std::fmt::Write as _;

use expect_test::expect;

use super::*;

const ONE: Shooter = Shooter::Tracker([1; 6]);
const TWO: Shooter = Shooter::Tracker([2; 6]);
const VIEW: View = View {
    eye: Vec3::new(0.0, 0.06, 3.0),
    half: Vec2::new(0.6, 0.3375),
};

fn thrown(flight: Flight, seconds: f32, seed: u32) -> Clays {
    Clays::thrown(flight, &VIEW, seconds, seed)
}

fn at_clay(round: &Clays, index: usize) -> Vec3 {
    round.targets[index].at(round.clock).expect("in the air") - VIEW.eye
}

/// The direction that puts the middle of the shot on a clay.
fn led(round: &Clays) -> Vec3 {
    let mut dir = at_clay(round, 0);
    for _ in 0..4 {
        let shot = round.clone().shoot(ONE, VIEW.eye, dir, 0.0);
        let lead = shot.and_then(|shot| shot.lead).expect("passed the clay");
        let (right, up) = across(dir.normalize());
        dir = dir.normalize() * lead.distance - right * lead.middle.x - up * lead.middle.y;
    }
    dir
}

/// How many of 20 first shots break a clay.
fn breaks(flight: Flight, aim: impl Fn(&Clays) -> Vec3) -> usize {
    (0..20)
        .filter(|seed| {
            let mut round = thrown(flight, 0.7, *seed);
            let dir = aim(&round);
            let shot = round.shoot(ONE, VIEW.eye, dir, 0.0).expect("in the air");
            shot.lead.is_some_and(|lead| lead.pellets > 0)
        })
        .count()
}

#[test]
fn a_clay_that_crosses_needs_a_lead() {
    for flight in [Flight::Crosser, Flight::Rabbit] {
        let (straight, ahead) = (
            breaks(flight, |round| at_clay(round, 0)),
            breaks(flight, led),
        );
        assert!(straight <= 5, "{flight:?}: {straight} of 20 without a lead");
        assert!(ahead >= 17, "{flight:?}: {ahead} of 20 with a lead");
    }
}

#[test]
fn every_flight_can_be_broken() {
    for flight in Flight::ALL {
        let ahead = breaks(flight, led);
        assert!(ahead >= 16, "{flight:?}: {ahead} of 20");
    }
}

#[test]
fn a_shot_straight_at_a_crosser_is_behind_it() {
    let mut round = thrown(Flight::Crosser, 0.7, 3);
    let dir = at_clay(&round, 0);
    let lead = round
        .shoot(ONE, VIEW.eye, dir, 0.0)
        .and_then(|shot| shot.lead);
    let lead = lead.expect("passed the clay");
    let (needed, given) = lead.feet();
    assert!(lead.verdict().contains("behind"), "{}", lead.verdict());
    assert!(needed > 1.5 && given.abs() < 0.5, "{needed} {given}");
}

#[test]
fn a_late_report_is_scored_where_the_clay_was() {
    let mut round = thrown(Flight::Crosser, 0.7, 3);
    let dir = led(&round);
    round.advance(0.1, &VIEW, &[ONE]);
    let offset = |round: &Clays, ago| {
        let shot = round.clone().shoot(ONE, VIEW.eye, dir, ago);
        shot.and_then(|shot| shot.lead)
            .expect("passed")
            .middle
            .length()
    };
    assert!(offset(&round, 0.1) < 0.02, "{}", offset(&round, 0.1));
    assert!(offset(&round, 0.0) > 0.4, "{}", offset(&round, 0.0));
}

#[test]
fn every_clay_stays_on_the_screen_long_enough_to_shoot() {
    let near = View {
        eye: Vec3::new(0.0, 0.1, 2.5),
        half: Vec2::new(0.3, 0.17),
    };
    let wide = View {
        eye: Vec3::new(0.3, 0.2, 3.0),
        half: Vec2::new(1.5, 0.84),
    };
    for view in [VIEW, near, wide] {
        for flight in Flight::ALL {
            for seed in 0..20 {
                let clay = Clay::new(flight, 1.0, &view, &mut Dice::new(seed));
                let shown = (0..400_u16).map(|i| f32::from(i) * 0.01).filter(|t| {
                    clay.at(*t).is_some_and(|at| {
                        let glass = view.eye + (at - view.eye) * (view.eye.z / (view.eye.z - at.z));
                        glass.truncate().abs().cmple(view.half).all()
                    })
                });
                let seconds = shown.count() as f32 * 0.01;
                assert!(
                    (0.9..=4.5).contains(&seconds),
                    "{flight:?} {view:?}: {seconds} s"
                );
            }
        }
    }
}

#[test]
fn two_shots_in_the_air_at_once_both_score() {
    let mut round = thrown(Flight::Crosser, 0.7, 3);
    let dir = led(&round);
    for by in [ONE, TWO] {
        let shot = round.shoot(by, VIEW.eye, dir, 0.0).expect("in the air");
        assert!(shot.lead.is_some_and(|lead| lead.pellets > 0));
    }
    assert_eq!(
        round
            .roster
            .scores()
            .iter()
            .map(|s| s.points)
            .collect::<Vec<_>>(),
        [1, 1]
    );
    assert_eq!(round.advance(0.3, &VIEW, &[ONE, TWO]), [Event::Broke(0)]);
    assert!(
        round.shoot(ONE, VIEW.eye, dir, 0.0).is_none(),
        "it is broken"
    );
}

#[test]
fn a_clay_breaks_even_if_the_shot_arrives_after_it_has_landed() {
    let mut round = thrown(Flight::Rabbit, 0.5, 3);
    let left = round.targets[0].thrown + round.targets[0].lasts - round.clock;
    round.advance(left - 0.01, &VIEW, &[ONE]);
    let dir = led(&round);
    let shot = round.shoot(ONE, VIEW.eye, dir, 0.0).expect("in the air");
    assert!(shot.lead.is_some_and(|lead| lead.pellets > 0));
    assert_eq!(round.advance(0.02, &VIEW, &[ONE]), []);
    assert!(matches!(round.phase, Phase::Shown(_)));
    assert_eq!(round.advance(0.3, &VIEW, &[ONE]), [Event::Broke(0)]);
}

#[test]
fn a_round_is_recorded() {
    let mut round = Clays::new(7);
    let mut log = String::new();
    let mut fire_at = f32::INFINITY;
    while round.phase != Phase::Over {
        for event in round.advance(0.05, &VIEW, &[ONE]) {
            match event {
                Event::Called => {
                    let _ = writeln!(
                        log,
                        "{:5.1} {}: {}",
                        round.clock,
                        round.place(),
                        round.flight().name()
                    );
                }
                Event::Thrown(0) => fire_at = round.clock + 0.8,
                Event::Broke(clay) => {
                    let _ = writeln!(log, "{:5.1} clay {clay} broke", round.clock);
                }
                _ => {}
            }
        }
        if round.clock < fire_at {
            continue;
        }
        fire_at += 0.4;
        let Some(index) =
            (0..round.targets.len()).find(|i| round.targets[*i].at(round.clock).is_some())
        else {
            continue;
        };
        // Leads half of the clays.
        let dir = if index == 0 {
            led(&round)
        } else {
            at_clay(&round, index)
        };
        if let Some(lead) = round
            .shoot(ONE, VIEW.eye, dir, 0.0)
            .and_then(|shot| shot.lead)
        {
            let (needed, given) = lead.feet();
            let _ = writeln!(
                log,
                "{:5.1}   {:.0} m, lead {given:.1} of {needed:.1} ft: {}, {} pellets",
                round.clock,
                lead.distance,
                lead.verdict(),
                lead.pellets,
            );
        }
    }
    let score = round.roster.scores()[0];
    let _ = writeln!(
        log,
        "{} of {CLAYS} clays with {} shells",
        score.points, score.shots
    );
    expect![[r#"
              0.5 Stand 1 of 5, one clay: Going away
              3.4   34 m, lead 2.1 of 2.1 ft: Broken, 6 pellets
              3.5 clay 0 broke
              6.6 Stand 1 of 5, a pair: Going away
              9.4   33 m, lead 2.1 of 2.1 ft: Broken, 5 pellets
              9.5 clay 0 broke
              9.8   29 m, lead 0.0 of 2.0 ft: 2.0 ft behind, 0 pellets
             13.9 Stand 2 of 5, one clay: Straight up
             16.8   31 m, lead 0.5 of 0.5 ft: Broken, 7 pellets
             16.9 clay 0 broke
             20.0 Stand 2 of 5, a pair: Straight up
             22.9   31 m, lead 0.6 of 0.6 ft: Broken, 9 pellets
             23.0 clay 0 broke
             23.3   32 m, lead -0.1 of 0.5 ft: Broken, 3 pellets
             23.4 clay 1 broke
             26.5 Stand 3 of 5, one clay: Incoming
             29.4   31 m, lead 1.8 of 1.8 ft: Broken, 10 pellets
             29.6 clay 0 broke
             32.7 Stand 3 of 5, a pair: Incoming
             35.6   35 m, lead 2.2 of 2.2 ft: Broken, 5 pellets
             35.7 clay 0 broke
             36.0   34 m, lead -0.1 of 1.8 ft: Broken, 1 pellets
             36.1 clay 1 broke
             39.2 Stand 4 of 5, one clay: Rabbit
             42.1   31 m, lead 2.8 of 2.8 ft: Broken, 5 pellets
             42.3 clay 0 broke
             45.4 Stand 4 of 5, a pair: Rabbit
             48.3   34 m, lead 3.3 of 3.3 ft: Broken, 11 pellets
             48.4 clay 0 broke
             48.7   33 m, lead 0.0 of 3.1 ft: 3.1 ft behind, 0 pellets
             52.6 Stand 5 of 5, one clay: Crosser
             55.5   35 m, lead 3.0 of 3.0 ft: Broken, 6 pellets
             55.7 clay 0 broke
             58.8 Stand 5 of 5, a pair: Crosser
             61.7   37 m, lead 3.7 of 3.7 ft: Broken, 5 pellets
             61.9 clay 0 broke
             62.1   35 m, lead 0.0 of 3.1 ft: 3.1 ft behind, 0 pellets
            12 of 15 clays with 15 shells
        "#]]
    .assert_eq(&log);
}
