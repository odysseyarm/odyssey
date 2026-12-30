use std::fmt::Write as _;

use expect_test::expect;

use super::super::sounds::CUES;
use super::super::sounds::tests::clips;
use super::*;
use crate::roster::tests::players;

const ONE: Shooter = Shooter::Tracker([1; 6]);
const TWO: Shooter = Shooter::Tracker([2; 6]);
const FRAME: f32 = 1.0 / 60.0;

/// Plays a fight with one shot every `pace` seconds at what `aim` chooses.
fn play(pace: f32, aim: impl Fn(&Fight) -> Option<Part>) -> (Fight, String) {
    let (mut fight, mut group) = (Fight::new(7), Group::default());
    let mut log = String::new();
    let mut next = 2.0;
    while !fight.finished {
        assert!(fight.clock < 300.0, "the fight never ends");
        let act = fight.turn;
        // `Run` does this for the group.
        group.heal(FRAME);
        let mut events = fight.advance(&mut group, FRAME);
        if fight.clock >= next {
            next += pace;
            events.extend(fight.shoot(&mut group, ONE, aim(&fight), 0.0));
        }
        for event in events {
            if !matches!(event, Event::Hit { .. } | Event::Clang(_) | Event::Missed) {
                let _ = writeln!(log, "{:5.1} {event:?}", fight.clock);
            }
        }
        if fight.turn != act && fight.act.strike().is_some() {
            let _ = writeln!(log, "{:5.1} {:?}", fight.clock, fight.act);
        }
    }
    let score = *group.roster.score(ONE);
    let _ = writeln!(
        log,
        "{} hearts, {} points, {} shots",
        group.hearts, score.points, score.shots
    );
    (fight, log)
}

/// Stops every attack, and otherwise shoots at what matters.
fn careful(fight: &Fight) -> Part {
    if fight.warning().is_some() {
        return Part::Key;
    }
    let lock = fight.locks.iter().position(|hits| *hits > 0);
    lock.map_or(Part::Head, Part::Lock)
}

#[test]
fn the_swing_and_the_strength_of_the_jailer_follow_the_pace() {
    let measure = |pace: f32| {
        let mut fight = Fight::new(1);
        let mut group = Group {
            pace,
            ..Group::default()
        };
        group.roster.join(&players(2));
        while fight.warning().is_none() {
            fight.advance(&mut group, FRAME);
        }
        let (guard, start) = (fight.key, fight.clock);
        while !fight.struck {
            fight.advance(&mut group, FRAME);
        }
        (guard, fight.head, fight.clock - start)
    };
    let [fast, normal, slow] = [0.7, 1.0, 1.8].map(measure);
    assert_eq!([fast.0, normal.0, slow.0], [3, 3, 2]);
    assert_eq!([fast.1, normal.1, slow.1], [46, 32, 18]);
    assert!(fast.2 < normal.2 && normal.2 < slow.2, "{fast:?} {slow:?}");
}

#[test]
fn a_careful_player_wins() {
    let (fight, log) = play(0.8, |fight| Some(careful(fight)));
    assert!(fight.won());
    expect![[r#"
              2.0 Woke
              4.4 LockBroke(0)
              7.6 LockBroke(1)
             10.8 LockBroke(2)
             10.8 CageOpened
             14.7 Sweep
             15.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             18.2 Sweep
             19.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             22.2 Sweep
             23.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             26.2 Sweep
             27.6 Blocked { by: Tracker([1, 1, 1, 1, 1, 1]) }
             30.0 Beaten
             34.4 Finished
            5 hearts, 2650 points, 36 shots
        "#]]
    .assert_eq(&log);
}

#[test]
fn a_player_who_ignores_the_key_loses() {
    let (fight, log) = play(4.0, |_| Some(Part::Body));
    assert!(!fight.won());
    expect![[r#"
              2.0 Woke
              8.3 Sweep
              9.9 Hurt
             11.8 Sweep
             13.8 Hurt
             16.1 Sweep
             18.5 Hurt
             21.3 Sweep
             24.0 Hurt
             27.1 Sweep
             30.0 Hurt
             30.7 Lost
             34.3 Finished
            0 hearts, 80 points, 8 shots
        "#]]
    .assert_eq(&log);
}

#[test]
fn the_fight_ends_when_nobody_shoots() {
    let (fight, _) = play(f32::INFINITY, |_| None);
    assert!(!fight.won());
    assert!(fight.clock < 60.0, "{}", fight.clock);
}

#[test]
fn a_key_opens_a_lock_and_a_scroll_makes_shots_stronger() {
    let mut group = Group {
        keys: 1,
        power: 2,
        ..Group::default()
    };
    let mut fight = Fight::new(1);
    fight.advance(&mut group, GRACE);
    let woke = [Event::Woke, Event::LockBroke(0), Event::Missed];
    assert_eq!(fight.shoot(&mut group, ONE, None, 0.0), woke);
    fight.shoot(&mut group, ONE, Some(Part::Lock(1)), 0.0);
    assert_eq!(fight.locks, [0, LOCK_HITS - 2, LOCK_HITS]);
}

fn awake(count: u8) -> (Fight, Group) {
    let (mut fight, mut group) = (Fight::new(1), Group::default());
    group.roster.join(&players(count));
    fight.advance(&mut group, GRACE);
    let woke = [Event::Woke, Event::Missed];
    assert_eq!(fight.shoot(&mut group, ONE, None, 0.0), woke);
    (fight, group)
}

#[test]
fn a_shot_at_the_start_does_not_wake_the_jailer() {
    let (mut fight, mut group) = (Fight::new(1), Group::default());
    fight.advance(&mut group, GRACE * 0.9);
    assert_eq!(fight.shoot(&mut group, ONE, Some(Part::Body), 0.0), []);
    assert_eq!((fight.act, group.roster.scores().len()), (Act::Asleep, 0));
}

#[test]
fn the_head_is_safe_until_every_lock_is_broken() {
    let (mut fight, mut group) = awake(1);
    for lock in 0..LOCKS {
        assert_eq!(
            fight.shoot(&mut group, ONE, Some(Part::Head), 0.0),
            [Event::Clang(Part::Head)]
        );
        let mut events = Vec::new();
        for _ in 0..LOCK_HITS {
            events = fight.shoot(&mut group, ONE, Some(Part::Lock(lock)), 0.0);
        }
        assert!(events.contains(&Event::LockBroke(lock)), "{events:?}");
        assert_eq!(events.contains(&Event::CageOpened), lock == LOCKS - 1);
        assert_eq!(fight.act, Act::Staggering);
    }
    let hit = fight.shoot(&mut group, ONE, Some(Part::Head), 0.0);
    assert!(
        matches!(hit[..], [Event::Hit { points: 50, .. }]),
        "{hit:?}"
    );
}

#[test]
fn a_group_needs_more_hits_and_one_missing_keeps_the_streak_of_another() {
    let (mut fight, mut group) = awake(2);
    for _ in 0..LOCK_HITS * 2 - 1 {
        fight.shoot(&mut group, ONE, Some(Part::Lock(0)), 0.0);
    }
    fight.shoot(&mut group, TWO, None, 0.0);
    let score = group.roster.score(ONE);
    assert_eq!(score.streak, LOCK_HITS * 2 - 1);
    assert_eq!(fight.act, Act::Waking);
    let broken = fight.shoot(&mut group, TWO, Some(Part::Lock(0)), 0.0);
    assert!(broken.contains(&Event::LockBroke(0)), "{broken:?}");
}

#[test]
fn an_attack_is_stopped_only_before_it_arrives() {
    for late in [false, true] {
        let (mut fight, mut group) = awake(1);
        fight.begin(Act::Slam);
        let strike = Act::Slam.strike().unwrap();
        let events = fight.advance(&mut group, strike + if late { 0.01 } else { -0.01 });
        assert_eq!(events, if late { vec![Event::Hurt] } else { vec![] });
        fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
        let second = fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
        assert_eq!(second.contains(&Event::Blocked { by: ONE }), !late);
        let whole = Group::default().hearts;
        assert_eq!(group.hearts, whole - u32::from(late));
    }
}

#[test]
fn a_shot_that_is_reported_late_still_stops_the_attack() {
    for (ago, stops) in [(0.2, true), (0.05, false)] {
        let (mut fight, mut group) = awake(1);
        group.hearts = 1;
        fight.begin(Act::Slam);
        fight.advance(&mut group, Act::Slam.strike().unwrap() - 0.01);
        fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
        assert_eq!(fight.advance(&mut group, 0.1), [Event::Hurt]);
        let events = fight.shoot(&mut group, ONE, Some(Part::Key), ago);
        assert_eq!(events.contains(&Event::Blocked { by: ONE }), stops);
        assert_eq!(group.hearts, u32::from(stops));
    }
}

#[test]
fn a_sleeping_jailer_is_whole_and_the_key_follows_who_is_left() {
    let (mut fight, mut group) = (Fight::new(1), Group::default());
    group.roster.join(&players(4));
    fight.advance(&mut group, GRACE);
    assert!(
        (fight.strength() - 1.0).abs() < 1e-6,
        "{}",
        fight.strength()
    );
    fight.shoot(&mut group, ONE, None, 0.0);
    group.roster.join(&[ONE]);
    fight.advance(&mut group, FRAME);
    fight.begin(Act::Slam);
    fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
    let second = fight.shoot(&mut group, ONE, Some(Part::Key), 0.0);
    assert!(second.contains(&Event::Blocked { by: ONE }), "{second:?}");
}

#[test]
fn acts_last_as_long_as_their_clips_and_strike_with_their_sound() {
    let clips = clips("jailer");
    for act in [
        Act::Waking,
        Act::Slam,
        Act::Sweep,
        Act::Staggering,
        Act::Dying,
        Act::Roaring,
    ] {
        let (_, long) = clips.iter().find(|(name, _)| name == act.clip()).unwrap();
        let off = (act.seconds() + act.skipped() - *long as f32).abs();
        assert!(off < 0.03, "{act:?} is {off} s off its clip");
    }
    let slam = CUES.iter().find(|cue| cue.3 == "jailer_slam").unwrap();
    assert_eq!(Act::Slam.strike(), Some(slam.2));
}
