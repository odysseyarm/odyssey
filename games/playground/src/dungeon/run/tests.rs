use std::fmt::Write as _;

use expect_test::expect;

use super::super::group::WOUND;
use super::super::sounds::tests::clips;
use super::*;
use crate::players::LATEST;
use crate::roster::tests::players as crowd;
use crate::window::within_room;

const ONE: Shooter = Shooter::Tracker([1; 6]);
const FRAME: f32 = 1.0 / 60.0;

/// Advances until the jailer or the end, with one shot every `pace` seconds at what `aim`
/// chooses, and checks each frame.
fn play(
    site: Site,
    seed: u32,
    players: usize,
    pace: f32,
    aim: impl Fn(&Run) -> Option<Aimed>,
    check: impl Fn(&Run),
) -> (Run, String) {
    let everyone = crowd(9);
    let mut run = Run::new(site, seed, &everyone[..players]);
    let mut log = String::new();
    let mut next = 2.0;
    let _ = writeln!(log, "  0.0 {}", room(&run));
    while !matches!(run.stage, Stage::Jailer | Stage::Over) {
        assert!(run.clock < 600.0, "seed {seed} never ends: {run:?}");
        let mut events = run.advance(FRAME, &everyone[..players]);
        if run.clock >= next {
            next += pace;
            events.extend(run.shoot(ONE, aim(&run), 0.0));
        }
        check(&run);
        for event in events {
            let line = match event {
                Event::Hurt(id) => format!("{:?} hurts", run.room.creatures[id].kind),
                Event::Took(index) => {
                    format!("{:?} of {:?}", run.room.prizes[index], run.room.prizes)
                }
                Event::Entered if run.stage == Stage::Fighting => room(&run),
                Event::Cleared | Event::Entered | Event::Won | Event::Lost => {
                    format!("{event:?}")
                }
                _ => continue,
            };
            let _ = writeln!(log, "{:5.1} {line}", run.clock);
        }
    }
    let group = &run.group;
    let points: u32 = group.roster.scores().iter().map(|score| score.points).sum();
    let _ = writeln!(
        log,
        "{} of {} hearts, {points} points",
        group.hearts, group.most
    );
    (run, log)
}

#[test]
fn nobody_chooses_for_a_group_that_shoots() {
    for stage in [Stage::Prizes, Stage::Doors] {
        let mut run = Run::new(Site::Dungeon, 1, &[ONE]);
        run.room.prizes = vec![Prize::ALL[0]];
        run.begin(stage);
        let seconds = |run: &mut Run, seconds: f32| {
            for _ in 0..(seconds / FRAME) as u32 {
                run.advance(FRAME, &[ONE]);
            }
        };
        for _ in 0..4 {
            seconds(&mut run, IDLE - 1.0);
            assert_eq!(run.stage, stage);
            run.shoot(ONE, None, 0.0);
        }
        seconds(&mut run, IDLE + 1.0);
        assert_ne!(run.stage, stage);
    }
}

fn room(run: &Run) -> String {
    let kinds: Vec<_> = run
        .room
        .creatures
        .iter()
        .map(|creature| creature.kind)
        .collect();
    format!("{:?} {kinds:?}", run.room.theme)
}

/// Stops attacks, then shoots the nearest creature, and takes the first prize and door.
fn careful(run: &Run) -> Option<Aimed> {
    let nearest = run
        .room
        .creatures
        .iter()
        .enumerate()
        .filter(|(_, creature)| creature.alive() && !creature.hidden())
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
    let (run, log) = play(Site::Dungeon, 7, 1, 0.9, careful, |_| {});
    assert_eq!((run.stage, run.room.number), (Stage::Jailer, ROOMS));
    expect![[r#"
              0.0 Cellar [Slime, Slime, Bat, Bat]
             11.1 Cleared
             12.8 Scroll of [Scroll, Coin, Heart]
             16.9 Nest [Bat, Spider, Bat, Spider, Bat, Spider, Bat, Spider, Bat, Bat, Spider]
             27.3 Cleared
             29.0 Scroll of [Scroll, Key, Coin]
             33.1 Treasury [Skeleton, Mimic, Skeleton, Chest, Skeleton, Skeleton, Chest]
             42.6 Cleared
             44.3 Key of [Key, Coin, Heart]
             48.4 Cellar [Bat, Bat, Slime, Bat, Bat, Slime, Bat, Slime, Slime, Slime, Bat, Slime]
             70.5 Cleared
             72.2 Heart of [Heart, Coin, Key]
             76.3 Entered
            6 of 6 hearts, 3775 points
        "#]]
    .assert_eq(&log);
}

/// Seconds from the warning of a skeleton's attack to its arrival.
fn attack_time(run: &mut Run) -> f32 {
    run.room.creatures = vec![Creature::new(Kind::Skeleton, Path::Lane(0.0), 4.4)];
    run.room.creatures[0].begin(Act::Ready);
    run.room.rest = 0.0;
    while run.threats().next().is_none() {
        run.advance(FRAME, &[ONE]);
    }
    let start = run.clock;
    while run.advance(FRAME, &[ONE]) != [Event::Hurt(0)] {}
    run.clock - start
}

#[test]
fn attacks_follow_how_well_the_group_plays() {
    let mut run = Run::new(Site::Dungeon, 1, &[ONE]);
    let normal = attack_time(&mut run);
    assert!((normal - WARNING).abs() < 0.05, "{normal}");
    // The first attack took a heart.
    let slower = attack_time(&mut run);
    assert!(slower > normal * 1.1, "{slower}");

    for (hurts, faster) in [(1, false), (0, true)] {
        let mut run = Run::new(Site::Dungeon, 1, &[ONE]);
        run.room.creatures.clear();
        run.room.hurts = hurts;
        assert_eq!(run.advance(FRAME, &[ONE]), [Event::Cleared]);
        assert_eq!(run.group.pace < 1.0, faster);
    }
}

#[test]
fn a_run_ends_when_nobody_shoots() {
    let (run, log) = play(Site::Dungeon, 3, 1, f32::INFINITY, |_| None, |_| {});
    assert_eq!((run.stage, run.room.number), (Stage::Over, 0));
    expect![[r#"
              0.0 Crypt [Skeleton, Skeleton]
             11.1 Skeleton hurts
             15.3 Skeleton hurts
             20.2 Skeleton hurts
             26.2 Skeleton hurts
             32.9 Skeleton hurts
             33.2 Lost
            0 of 5 hearts, 0 points
        "#]]
    .assert_eq(&log);
}

#[test]
fn every_seed_and_group_makes_rooms_that_can_be_played() {
    for (site, seed) in seeds() {
        for players in [1, 2, 4, 9] {
            let check = |run: &Run| {
                assert!(run.threats().count() <= players.min(THREATS), "seed {seed}");
                for creature in run.room.creatures.iter().filter(|c| c.alive()) {
                    let at = creature.at();
                    let context = format!("{site:?} {seed}, {players} players: {creature:?}");
                    let edge = SIGHT * (DESIGN_EYE.z - at.z);
                    let inside = at.x.abs() < edge * 0.9 || creature.out < 1.0;
                    assert!(inside, "off the screen: {context}");
                    if site == Site::Dungeon && creature.kind != Kind::Bat {
                        let column = Vec3::new(run.room.columns, at.y, -COLUMN);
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
            let (run, _) = play(site, seed, players, 0.8 / players as f32, careful, check);
            let end = match site {
                Site::Dungeon => Stage::Jailer,
                Site::Sewer => Stage::Over,
            };
            assert_eq!(run.stage, end, "{site:?} {seed}, {players} players");
            assert_eq!(run.won(), site == Site::Sewer, "{site:?} {seed}");
            assert!(run.clock < 300.0, "seed {seed} takes {} s", run.clock);
        }
    }
}

#[test]
fn a_full_room_is_still_stronger_for_a_larger_group() {
    for (site, seed) in seeds() {
        for players in [1, 2, 4, 9] {
            let mut run = Run::new(site, seed, &crowd(9)[..players]);
            let theme = run.room.theme;
            let want = strength(ROOMS - 1, players);
            run.room = Room::new(site, ROOMS - 1, theme, want, &mut run.dice);
            let got = run.room.effort;
            let context = format!("{seed}, {players} players, {:?}", run.room.theme);
            assert!(
                (want..want + 4).contains(&got),
                "{got}, not {want}: {context}"
            );
            assert!(run.room.creatures.len() <= CROWD, "{context}");
        }
    }
}

#[test]
fn prizes_differ_and_always_help() {
    for (site, seed) in seeds() {
        let mut run = Run::new(site, seed, &[ONE]);
        for _ in 0..ROOMS {
            run.room.creatures.clear();
            run.advance(FRAME, &[ONE]);
            assert_eq!(run.stage, Stage::Prizes);
            let prizes = run.room.prizes.clone();
            assert_eq!(prizes.len(), 3, "seed {seed}: {prizes:?}");
            for (index, prize) in prizes.iter().enumerate() {
                assert!(prize.helps(site, &run.group), "seed {seed}: {prize:?}");
                assert!(!prizes[..index].contains(prize), "seed {seed}: {prizes:?}");
            }
            run.advance(RISE, &[ONE]);
            run.shoot(
                ONE,
                Some(Aimed::Prize(run.dice.clone().roll(3) as usize)),
                0.0,
            );
            run.advance(SINK, &[ONE]);
            run.shoot(ONE, Some(Aimed::Door(0)), 0.0);
            run.advance(OPEN + GLIDE, &[ONE]);
        }
        assert_eq!(run.room.number, ROOMS);
    }
}

fn seeds() -> impl Iterator<Item = (Site, u32)> {
    let sites = [Site::Dungeon, Site::Sewer].into_iter();
    sites.flat_map(|site| (0..60).map(move |seed| (site, seed)))
}

#[test]
fn a_careful_player_beats_the_giant_worm() {
    let (run, log) = play(Site::Sewer, 7, 1, 0.9, careful, |_| {});
    assert!(run.won());
    expect![[r#"
              0.0 Swarm [Worm, Roach, Roach, Roach, Roach, Roach]
              9.3 Cleared
             11.0 Fungus of [Fungus, Coin, Heart]
             15.1 Warren [Rat, Rat, Rat, Roach, Roach, Roach, Roach, Rat, Rat, Rat, Rat, Rat]
             29.1 Cleared
             30.8 Fungus of [Fungus, Scroll, Coin]
             34.9 Swarm [Worm, Roach, Worm, Roach, Roach, Roach, Roach, Roach, Worm, Worm, Roach, Roach]
             63.3 Cleared
             65.0 Scroll of [Scroll, Heart, Coin]
             69.1 Warren [Rat, Rat, Roach, Roach, Roach, Rat, Rat, Rat, Roach, Rat, Roach, Rat]
             84.9 Cleared
             86.6 Heart of [Heart, Scroll, Coin]
             90.7 Lair [Rat, Roach, Roach, Rat, Giant, Roach, Rat, Roach, Roach, Rat, Roach, Rat]
             98.6 Giant hurts
            106.9 Giant hurts
            111.8 Giant hurts
            120.0 Won
            3 of 6 hearts, 5475 points
        "#]]
    .assert_eq(&log);
}

#[test]
fn a_stopped_worm_rises_at_another_place() {
    let mut run = facing(Kind::Worm);
    let before = run.room.creatures[0].at();
    run.shoot(ONE, BODY, 0.0);
    assert_eq!(run.room.creatures[0].act, Act::Diving);
    run.advance(SUNK, &[ONE]);
    assert!(run.room.creatures[0].hidden());
    assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
    assert_eq!(run.advance(DIVE - SUNK, &[ONE]), [Event::Rippled(0)]);
    let pool = run.room.creatures[0].pool();
    assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
    assert_eq!(run.advance(RIPPLE, &[ONE]), [Event::Splashed(0)]);
    assert_eq!(run.room.creatures[0].act, Act::Waking);
    assert_eq!(Some(run.room.creatures[0].at()), pool);
    assert!(run.room.creatures[0].at().distance(before) > 1.0);
}

#[test]
fn the_giant_worm_takes_more_than_one_hit_to_stop() {
    let mut run = facing(Kind::Giant);
    (run.room.creatures[0].hits, run.room.creatures[0].guard) = (9, 2);
    assert!(
        !run.shoot(ONE, BODY, 0.0)
            .contains(&Event::Stopped { by: ONE })
    );
    assert!(
        run.shoot(ONE, BODY, 0.0)
            .contains(&Event::Stopped { by: ONE })
    );
}

#[test]
fn a_rat_leaves_its_den_without_a_jump() {
    for tunnel in [[sewer::Piece::Pipes; 2], [sewer::Piece::Passage; 2]] {
        for (path, home) in sewer::beds(tunnel) {
            let mut run = facing(Kind::Rat);
            run.room.creatures = vec![Creature::new(Kind::Rat, path, home)];
            run.room.creatures[0].wakes = 0.0;
            let mut last = run.room.creatures[0].at();
            while run.room.creatures[0].act != Act::Ready {
                run.advance(FRAME, &[ONE]);
                let at = run.room.creatures[0].at();
                let step = at.distance(last);
                assert!(step < 0.12, "{step} m in one frame from {last} on {path:?}");
                last = at;
            }
        }
    }
}

/// A room with one creature that is about to attack.
fn facing(kind: Kind) -> Run {
    let site = match kind {
        Kind::Rat | Kind::Roach | Kind::Worm | Kind::Giant => Site::Sewer,
        _ => Site::Dungeon,
    };
    let mut run = Run::new(site, 1, &[ONE]);
    let place = (Path::Lane(0.0), kind.near());
    let (path, home) = if kind.swims() {
        sewer::pools(kind)[0]
    } else {
        place
    };
    run.room.creatures = vec![Creature::new(kind, path, home)];
    run.room.creatures[0].begin(Act::Threatening);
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
            hurt |= run.advance(FRAME, &[ONE]).contains(&Event::Hurt(0));
        }
        assert_eq!(hurt, late);
        let events = run.shoot(ONE, BODY, 0.0);
        assert_eq!(events.contains(&Event::Stopped { by: ONE }), !late);
        assert_eq!(run.room.creatures[0].act == Act::Reeling, !late);
    }
}

#[test]
fn a_shot_that_is_reported_late_still_stops_the_attack() {
    for (ago, stops) in [(0.2, true), (0.05, false)] {
        let mut run = facing(Kind::Skeleton);
        run.group.hearts = 1;
        run.advance(WARNING - Kind::Skeleton.attack().hit, &[ONE]);
        let events = run.advance(Kind::Skeleton.attack().hit + 0.1, &[ONE]);
        assert_eq!(events, [Event::Hurt(0)]);
        assert_eq!(run.stage, Stage::Fighting, "a report can still arrive");
        let events = run.shoot(ONE, BODY, ago);
        assert_eq!(events.contains(&Event::Stopped { by: ONE }), stops);
        assert_eq!(run.group.hearts, u32::from(stops));
        run.advance(LATEST, &[ONE]);
        assert_eq!(run.stage == Stage::Lost, !stops);
    }
}

#[test]
fn a_late_stop_gives_back_the_pace_and_the_clean_room() {
    // The slowest pace does not change with a lost heart, so it cannot be worked out backward.
    for pace in [1.0, 1.7, 1.8] {
        let mut run = facing(Kind::Skeleton);
        run.group.pace = pace;
        run.advance(WARNING - Kind::Skeleton.attack().hit, &[ONE]);
        let events = run.advance(Kind::Skeleton.attack().hit + 0.1, &[ONE]);
        assert_eq!(events, [Event::Hurt(0)]);
        assert!(run.group.pace >= pace);
        run.shoot(ONE, BODY, 0.2);
        assert_eq!((run.group.pace, run.room.hurts), (pace, 0));
        run.room.creatures.clear();
        assert_eq!(run.advance(FRAME, &[ONE]), [Event::Cleared]);
        assert!(run.group.pace < pace);
    }
}

#[test]
fn a_run_follows_who_joins_and_who_leaves() {
    let two = crowd(2);
    let mut run = Run::new(Site::Dungeon, 1, &[ONE]);
    let mut state = |present: &[Shooter]| {
        run.advance(FRAME, present);
        (run.group.guard(), run.group.roster.number(two[1]))
    };
    assert_eq!(state(&[ONE]), (2, None));
    assert_eq!(state(&two), (3, Some(2)));
    assert_eq!(state(&[ONE]).0, 2);
    assert_eq!(state(&[]).0, 2);
}

#[test]
fn a_run_goes_on_and_ends_when_everyone_leaves_after_a_room() {
    for site in [Site::Dungeon, Site::Sewer] {
        let mut run = Run::new(site, 1, &[ONE]);
        run.room.creatures.clear();
        while run.stage != Stage::Over {
            run.advance(FRAME, &[ONE]);
            assert!(run.clock < 150.0, "{:?} never ends", run.stage);
        }
        assert_eq!((run.room.number, run.won()), (1, false));
    }
}

/// Whether a point is inside the screen. `at` is above the floor.
fn seen(eye: Vec3, aspect: f32, at: Vec3) -> bool {
    let line = at + Vec3::Y * FLOOR - eye;
    let glass = eye + line * (eye.z / -line.z);
    glass.x.abs() < WIDTH / 2.0 && glass.y.abs() < WIDTH / 2.0 / aspect
}

#[test]
fn everything_to_shoot_is_on_the_screen_for_every_player_and_window() {
    let mut targets = vec![("the head of the jailer", Vec3::new(0.0, 2.3, -6.4))];
    targets.push(("the raised key", Vec3::new(-0.9, 2.7, -6.4)));
    for side in [-1.0, 1.0] {
        targets.push(("a door", Vec3::new(side * 3.4, 1.5, -12.0)));
        targets.push(("a prize", Vec3::new(side * 1.5, 1.1, -5.0)));
        for kind in [Kind::Spider, Kind::Slimelet, Kind::Skeleton, Kind::Mimic] {
            let mut creature = Creature::new(kind, Path::Lane(side * LANES[6]), kind.near());
            creature.begin(Act::Ready);
            let at = creature.at() + Vec3::Y * creature.middle();
            targets.push(("a creature on the floor", at));
        }
    }
    for (path, _) in sewer::cracks([sewer::Piece::Straight; 2]) {
        let mut roach = Creature::new(Kind::Roach, path, Kind::Roach.near());
        roach.begin(Act::Ready);
        targets.push(("a roach", roach.at()));
    }
    for (path, away) in sewer::beds([sewer::Piece::Pipes; 2]) {
        let mut rat = Creature::new(Kind::Rat, path, away);
        (rat.away, rat.out) = (Kind::Rat.near(), 1.0);
        rat.begin(Act::Ready);
        targets.push(("a rat", rat.at() + Vec3::Y * rat.middle()));
    }
    for aspect in [
        9.0 / 16.0,
        4.0 / 3.0,
        16.0 / 10.0,
        16.0 / 9.0,
        21.0 / 9.0,
        32.0 / 9.0,
    ] {
        for x in [-3.0, 0.0, 3.0] {
            for y in [-2.0, 0.0, 2.0] {
                for z in [0.2, 1.2, 2.0, 6.0] {
                    let eye = within_room(Vec3::new(x, y, z), aspect);
                    for (what, at) in &targets {
                        assert!(
                            seen(eye, aspect, *at),
                            "{what} at {at} from {eye}, {aspect}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn a_shield_stops_a_shot_and_not_an_attack() {
    let mut run = facing(Kind::Skeleton);
    let shield = Some(Aimed::Creature {
        id: 0,
        shield: true,
    });
    assert_eq!(run.shoot(ONE, shield, 0.0), [Event::Clang(0)]);
    assert_eq!(run.room.creatures[0].act, Act::Threatening);
    assert_eq!(run.room.creatures[0].hits, Kind::Skeleton.hits());
}

#[test]
fn a_slime_splits_and_the_room_is_clear_only_after_both_halves() {
    let mut run = facing(Kind::Slime);
    run.shoot(ONE, BODY, 0.0);
    run.shoot(ONE, BODY, 0.0);
    assert_eq!(run.room.creatures.len(), 3);
    for id in [1, 2] {
        run.advance(2.0, &[ONE]);
        assert_eq!(run.stage, Stage::Fighting);
        run.shoot(ONE, Some(Aimed::Creature { id, shield: false }), 0.0);
    }
    assert_eq!(run.advance(1.1, &[ONE]), [Event::Cleared]);
}

#[test]
fn a_chest_opens_once_and_does_not_hold_up_the_group() {
    let mut run = facing(Kind::Chest);
    run.room.creatures[0] = Creature::new(Kind::Chest, Path::Lane(0.0), CHEST);
    assert_eq!(run.advance(FRAME, &[ONE]), [Event::Cleared]);
    let opened = Event::Opened {
        by: ONE,
        points: 200,
    };
    assert_eq!(run.shoot(ONE, BODY, 0.0), [opened]);
    assert_eq!(run.shoot(ONE, BODY, 0.0), [Event::Missed]);
}

#[test]
fn a_barrel_breaks_once_and_keeps_the_streak() {
    let mut run = facing(Kind::Slime);
    run.shoot(ONE, BODY, 0.0);
    let prop = Some(Aimed::Prop(2));
    let broke = Event::Broke {
        by: ONE,
        prop: 2,
        points: SCRAP,
    };
    assert_eq!(run.shoot(ONE, prop, 0.0), [broke]);
    assert_eq!(run.group.roster.scores()[0].streak, 2);
    assert_eq!(run.shoot(ONE, prop, 0.0), [Event::Missed]);
    run.room = Room::new(run.site, 1, run.room.theme, strength(1, 1), &mut run.dice);
    assert_eq!(run.shoot(ONE, prop, 0.0), [broke]);
}

#[test]
fn a_shot_before_the_prizes_are_up_takes_nothing() {
    let mut run = facing(Kind::Bat);
    run.shoot(ONE, BODY, 0.0);
    run.advance(1.1, &[ONE]);
    assert_eq!(run.stage, Stage::Prizes);
    assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0)), 0.0), [Event::Missed]);
    run.advance(RISE, &[ONE]);
    assert_eq!(run.shoot(ONE, Some(Aimed::Prize(0)), 0.0), [Event::Took(0)]);
    assert_eq!(run.shoot(ONE, Some(Aimed::Door(0)), 0.0), [Event::Missed]);
    assert_eq!(run.group.roster.scores()[0].shots, 1);
}

#[test]
fn the_jailer_meets_what_the_group_carries() {
    let mut run = facing(Kind::Bat);
    run.group.hearts = 2;
    run.room.doors = vec![None];
    for prize in [Prize::Heart, Prize::Key, Prize::Scroll] {
        run.take(Some(ONE), prize);
    }
    run.begin(Stage::Leaving(0));
    assert_eq!(run.advance(OPEN + GLIDE, &[ONE]), [Event::Entered]);
    let Run { fight, group, .. } = &mut run;
    let fight = fight.as_mut().unwrap();
    fight.advance(group, 1.0);
    let opened = super::super::rules::Event::LockBroke(0);
    assert!(fight.shoot(group, ONE, None, 0.0).contains(&opened));
    assert_eq!((group.hearts, group.most), (3, 6));
    assert_eq!((group.keys, group.power), (1, 2));
}

#[test]
fn the_mark_of_a_lost_heart_fades_as_fast_in_front_of_the_jailer() {
    let mut run = facing(Kind::Bat);
    for fight in [None, Some(Fight::new(1))] {
        run.fight = fight;
        run.group.hurt();
        run.advance(WOUND / 4.0, &[ONE]);
        if let Some(fight) = &mut run.fight {
            fight.advance(&mut run.group, WOUND / 4.0);
        }
        assert!((run.group.wound - 0.75).abs() < 1e-6, "{}", run.group.wound);
    }
}

#[test]
fn acts_last_as_long_as_their_clips() {
    for kind in [
        Kind::Spider,
        Kind::Bat,
        Kind::Slime,
        Kind::Skeleton,
        Kind::Mimic,
        Kind::Rat,
        Kind::Roach,
        Kind::Worm,
    ] {
        let clips = clips(kind.file());
        let attack = kind.attack();
        let mut timed = vec![("die", kind.dying())];
        if !kind.hurries() {
            timed.push((attack.clip, attack.seconds));
        }
        match kind {
            Kind::Mimic => timed.push(("wake", kind.waking())),
            Kind::Worm => timed.push(("rise", kind.waking())),
            _ => {}
        }
        for (name, seconds) in timed {
            let (_, long) = clips.iter().find(|clip| clip.0 == name).unwrap();
            let off = (seconds - *long as f32).abs();
            assert!(off < 0.03, "{name} of {kind:?} is {off} s off its clip");
        }
        for act in [
            Act::Dormant,
            Act::Rippling,
            Act::Waking,
            Act::Coming,
            Act::Ready,
            Act::Striking,
            Act::Reeling,
            Act::Diving,
            Act::Dying,
        ] {
            let mut creature = Creature::new(kind, Path::Lane(0.0), 5.0);
            creature.act = act;
            let (name, ..) = creature.clip();
            assert!(clips.iter().any(|clip| clip.0 == name), "{kind:?} {act:?}");
        }
    }
}
