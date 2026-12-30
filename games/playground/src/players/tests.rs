use std::time::Duration;

use bevy::time::TimeUpdateStrategy;

use super::*;
use crate::game::tests::{app, show};
use crate::rules::{Rules, STEADY_SHOTS};

/// Aims at the center of a 2 m by 1 m screen from 1 m to its right. The tracker's own pose is
/// elsewhere, because only the sight line matters to a player.
pub(crate) fn tracker(id: u8) -> Tracker {
    let pose = Pose {
        rotation: Default::default(),
        translation: Default::default(),
    };
    let mut aim_pose = pose;
    let sights = Vec3::new(2.0, -0.5, 2.0);
    let back = (sights - Vec3::new(1.0, -0.5, 0.0)).normalize();
    let axes = [Vec3::Y.cross(back), Vec3::Y, back];
    for row in 0..3 {
        aim_pose.translation[row] = sights[row];
        for (column, axis) in axes.iter().enumerate() {
            aim_pose.rotation[(row, column)] = axis[row];
        }
    }
    let mut latest = TrackingEvent {
        timestamp: 1,
        aimpoint: Default::default(),
        pose,
        aim_pose,
        distance: 2.2,
        screen_id: 0.into(),
    };
    (latest.aimpoint.x, latest.aimpoint.y) = (0.5, 0.5);
    let mut tracker = Tracker::new([id; 6]);
    tracker.aim.track(latest);
    tracker
}

fn hub(trackers: Vec<Tracker>) -> Hub {
    let glass = Glass {
        center: Vec3::new(1.0, -0.5, 0.0),
        size: Vec2::new(2.0, 1.0),
    };
    Hub {
        desktop: Desktop::Connected,
        glass: Some(glass),
        chosen: Some(0.into()),
        trackers,
        ..Hub::default()
    }
}

#[test]
fn the_argument_wins_then_the_screen_in_play_then_the_saved_choice() {
    let screen = |id: u8| Some(ScreenId::new(id));
    let calibrated = |ids: &[u8]| std::array::from_fn(|id| ids.contains(&(id as u8)));
    for (argument, held, saved, ids, want) in [
        (None, None, None, &[][..], Target::Uncalibrated(None)),
        (None, screen(0), screen(1), &[], Target::Uncalibrated(None)),
        (None, None, None, &[1], Target::Screen(ScreenId::new(1))),
        (
            None,
            None,
            screen(0),
            &[5],
            Target::Screen(ScreenId::new(5)),
        ),
        (None, None, None, &[0, 1], Target::Ask),
        (
            None,
            None,
            screen(1),
            &[0, 1],
            Target::Screen(ScreenId::new(1)),
        ),
        (None, None, screen(2), &[0, 1], Target::Ask),
        (None, None, screen(u8::MAX), &[0, 1], Target::Ask),
        (
            None,
            screen(0),
            None,
            &[0, 1],
            Target::Screen(ScreenId::new(0)),
        ),
        (
            None,
            screen(0),
            screen(1),
            &[0, 1],
            Target::Screen(ScreenId::new(0)),
        ),
        (
            None,
            screen(0),
            None,
            &[1],
            Target::Screen(ScreenId::new(1)),
        ),
        (None, screen(0), None, &[1, 2], Target::Ask),
        (
            None,
            screen(0),
            screen(2),
            &[1, 2],
            Target::Screen(ScreenId::new(2)),
        ),
        (
            screen(1),
            None,
            screen(0),
            &[0, 1],
            Target::Screen(ScreenId::new(1)),
        ),
        (
            screen(1),
            screen(0),
            None,
            &[0, 1],
            Target::Screen(ScreenId::new(1)),
        ),
        (
            screen(1),
            None,
            None,
            &[1],
            Target::Screen(ScreenId::new(1)),
        ),
        (screen(1), None, None, &[0], Target::Uncalibrated(screen(1))),
        (
            screen(1),
            screen(0),
            screen(0),
            &[0, 2],
            Target::Uncalibrated(screen(1)),
        ),
        (screen(1), None, None, &[], Target::Uncalibrated(screen(1))),
    ] {
        assert_eq!(
            target(argument, held, saved, calibrated(ids)),
            want,
            "argument {argument:?}, held {held:?}, saved {saved:?}, calibrated {ids:?}"
        );
    }
}

#[test]
fn a_screen_that_leaves_the_list_is_not_calibrated() {
    let screen = |id: u8| ScreenInfo {
        id: id.into(),
        ..info([[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]])
    };
    let mut hub = Hub::default();
    let calibrated = |hub: &Hub| {
        let screens = ScreenId::all().zip(hub.calibrated());
        let ids = screens.filter_map(|(id, is)| is.then_some(id.get()));
        ids.collect::<Vec<_>>()
    };
    hub.set_screens(&[screen(1), screen(4)]);
    assert_eq!(calibrated(&hub), [1, 4]);
    // A newer hub could have more screens than the game knows.
    hub.set_screens(&[screen(4), screen(200)]);
    assert_eq!(calibrated(&hub), [4]);
}

#[test]
fn players_keep_their_seats_while_desktop_restarts() {
    let mut hub = hub(vec![tracker(1)]);
    hub.seat_player([1; 6], "Left");
    hub.held = Some(0.into());
    hub.follow(Desktop::NotRunning);
    assert!(hub.trackers.is_empty() && hub.glass.is_none() && !hub.online());
    hub.follow(Desktop::Connected);
    assert!(hub.online() && hub.had_screen());
    assert_eq!(hub.name(Shooter::Tracker([1; 6])), "Left");
}

#[test]
fn a_shot_counts_only_from_the_chosen_screen() {
    let mut hub = hub(vec![tracker(1)]);
    let ours = hub.trackers[0].aim.latest.unwrap();
    let theirs = TrackingEvent {
        screen_id: 1.into(),
        ..ours
    };
    assert!(hub.shot([1; 6], &theirs).is_none());
    assert!(hub.shot([1; 6], &ours).is_some());
    assert_eq!(hub.trackers[0].shots, 1);
    hub.chosen = None;
    assert!(hub.shot([1; 6], &ours).is_none());
}

#[test]
fn a_tracker_aimed_at_another_screen_stops_aiming_and_later_leaves() {
    let settings = Settings::default();
    let mut hub = hub(vec![tracker(1), tracker(2)]);
    let ours = hub.trackers[1].aim.latest.unwrap();
    let theirs = TrackingEvent {
        screen_id: 1.into(),
        ..ours
    };
    hub.track([2; 6], theirs);
    assert_eq!(hub.aim(&hub.trackers[1]), None);
    assert_eq!(hub.view(&settings), View::Still);
    hub.trackers[1].aim.away = VIEW_HOLD;
    assert_eq!(hub.view(&settings), View::Tracker([1; 6]));
    assert_eq!(hub.present(&settings), [Shooter::Tracker([1; 6])]);
    hub.track([2; 6], ours);
    assert!(hub.aim(&hub.trackers[1]).is_some());
    assert_eq!(hub.present(&settings).len(), 2);
}

#[test]
fn a_tracker_plays_from_its_first_aim_until_a_minute_after_its_last() {
    let settings = Settings::default();
    let aimed = |away: f32, elsewhere: bool| {
        let mut tracker = tracker(2);
        (tracker.aim.away, tracker.aim.elsewhere) = (away, elsewhere);
        tracker
    };
    for (case, second, plays, listed) in [
        ("never aimed", Tracker::new([2; 6]), false, true),
        ("a lowered gun", aimed(PLAYER_HOLD - 1.0, false), true, true),
        ("put down", aimed(PLAYER_HOLD, false), false, true),
        ("just turned away", aimed(VIEW_HOLD - 1.0, true), true, true),
        ("at another screen", aimed(VIEW_HOLD, true), false, false),
    ] {
        let hub = hub(vec![tracker(1), second]);
        let two = Shooter::Tracker([2; 6]);
        assert_eq!(hub.present(&settings).contains(&two), plays, "{case}");
        assert_eq!(hub.invited(&settings).contains(&two), listed, "{case}");
        let alone = View::Tracker([1; 6]);
        let view = if plays { View::Still } else { alone };
        assert_eq!(hub.view(&settings), view, "{case}");
    }
}

#[test]
fn an_idle_tracker_does_not_hold_up_a_round_of_steady() {
    let settings = Settings::default();
    let hub = hub(vec![tracker(1), Tracker::new([2; 6])]);
    let rules = Rules {
        reflections: false,
        leaning: false,
    };
    let mut round = Round::new(Mode::Steady, 1, rules);
    round.seat(&hub.present(&settings), 16.0 / 9.0, hub.sight());
    round.advance(3.0);
    let line = round.plates()[0].center - DESIGN_EYE;
    let glass = DESIGN_EYE + line * (DESIGN_EYE.z / -line.z);
    for _ in 0..STEADY_SHOTS {
        round.shoot(Shooter::Tracker([1; 6]), DESIGN_EYE, glass, 0.0);
    }
    round.advance(0.1);
    assert_eq!(round.closing(), None);
    assert!(round.winners().is_empty(), "nobody else took part");
    round.advance(4.0);
    assert!(round.finished());
}

#[test]
fn the_distance_is_that_of_a_player_and_stays_when_nobody_plays() {
    let at = |id: u8, meters: f32, away: f32| {
        let mut tracker = tracker(id);
        let latest = tracker.aim.latest.as_mut().unwrap();
        latest.aim_pose.translation.z = meters;
        tracker.aim.away = away;
        tracker
    };
    for (first, second, want) in [
        ((2.0, 0.0), (5.0, 0.0), 2.0),
        ((2.0, 30.0), (5.0, 0.0), 2.0),
        ((2.0, PLAYER_HOLD), (5.0, 0.0), 5.0),
        ((2.0, 200.0), (5.0, 100.0), 5.0),
    ] {
        let hub = hub(vec![at(1, first.0, first.1), at(2, second.0, second.1)]);
        assert_eq!(hub.standing(), Some(want), "{first:?} {second:?}");
    }
    assert_eq!(hub(vec![Tracker::new([1; 6])]).standing(), None);
}

#[test]
fn only_trackers_that_can_shoot_play() {
    let settings = Settings::default();
    let mut blocked = tracker(1);
    blocked.gate = DeviceGate::UpdateRequired;
    let mut hub = hub(vec![blocked]);
    assert_eq!(hub.present(&settings), []);
    assert_eq!(hub.view(&settings), View::Keyboard);
    hub.trackers.push(tracker(2));
    assert_eq!(hub.present(&settings), [Shooter::Tracker([2; 6])]);
    assert_eq!(hub.view(&settings), View::Tracker([2; 6]));
    // Nobody knows where in the window it aims.
    hub.pane = Pane::Unknown;
    assert_eq!(hub.present(&settings), []);
    let aimed = hub.trackers[1].aim.latest.unwrap();
    assert!(hub.shot([2; 6], &aimed).is_none());
    assert_eq!(hub.trackers[1].shots, 0);
    hub.pane = Pane::Whole;
    assert_eq!(hub.present(&settings), [Shooter::Tracker([2; 6])]);
    // The screen isn't calibrated, or the player is asked which one it is.
    hub.chosen = None;
    assert_eq!(hub.present(&settings), []);
    assert_eq!(hub.view(&settings), View::Keyboard);
}

#[test]
fn a_click_counts_only_while_the_mouse_plays() {
    let alone = Settings::default();
    let joined = Settings {
        mouse_player: true,
        ..alone.clone()
    };
    for (settings, clicks) in [(&alone, false), (&joined, true)] {
        for trackers in [vec![], vec![tracker(1)]] {
            let present = hub(trackers).present(settings);
            assert_eq!(present.contains(&Shooter::Mouse), clicks, "{present:?}");
        }
        for (shooter, counts) in [(Shooter::Mouse, clicks), (Shooter::Tracker([1; 6]), true)] {
            let shot = Shot {
                shooter,
                aim: Vec2::ZERO,
                from: None,
                ago: 0.0,
            };
            assert_eq!(shot.counts(settings), counts, "{shooter:?}");
        }
    }
}

#[test]
fn a_page_takes_only_shots_that_were_fired_after_a_moment() {
    let mut app = app();
    let frame = Duration::from_millis(100);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(frame));
    let takes = |app: &App, ago: f32| {
        let shot = Shot {
            shooter: Shooter::Tracker([1; 6]),
            aim: Vec2::ZERO,
            from: None,
            ago,
        };
        app.world().resource::<Page>().takes(&shot)
    };
    for page in [Screen::Games, Screen::Dungeon, Screen::Results] {
        show(&mut app, page);
        for tenths in 1..=12_u8 {
            app.update();
            // Half a frame off, so that rounding does not decide.
            let fired = |ago: f32| f32::from(tenths) / 10.0 - ago;
            for ago in [0.05, 0.25] {
                let meant = fired(ago) > SETTLE;
                assert_eq!(takes(&app, ago), meant, "{page:?}, {tenths} {ago}");
            }
        }
    }
}

#[test]
fn only_its_own_answer_ends_a_zero() {
    let mut hub = hub(vec![tracker(1)]);
    let counting = Some(Zero::Counting(2.0));
    hub.trackers[0].zero = counting;
    hub.zeroed([1; 6], true);
    assert_eq!(hub.trackers[0].zero, counting);

    hub.trackers[0].stop_counting();
    assert_eq!(hub.trackers[0].zero, None);
    hub.zeroed([1; 6], true);
    let ended = Some(Zero::Ended {
        worked: true,
        since: 0.0,
    });
    assert_eq!(hub.trackers[0].zero, ended);
    hub.trackers[0].stop_counting();
    assert_eq!(hub.trackers[0].zero, ended);
}

#[test]
fn a_window_is_its_part_of_the_screen() {
    let glass = hub(vec![]).glass.unwrap();
    let right = Pane::Part(Rect::new(0.5, 0.0, 1.0, 0.5));
    assert_eq!(
        glass.within(right),
        Glass {
            center: Vec3::new(1.5, -0.25, 0.0),
            size: Vec2::new(1.0, 0.5)
        }
    );
    assert_eq!(glass.within(Pane::Whole), glass);
}

#[test]
fn the_age_of_a_shot_survives_a_clock_that_wraps() {
    for (fired, now, want) in [
        (100_000, 130_000, 0.03),
        (u32::MAX - 9_999, 10_000, 0.02),
        (130_000, 100_000, 0.0),
        (0, 5_000_000, LATEST),
    ] {
        let ago = seconds_since(fired, now);
        assert!((ago - want).abs() < 1e-4, "{fired} {now}: {ago}");
    }
}

#[test]
fn a_player_who_leaves_keeps_their_name_and_color() {
    let mut hub = hub(vec![tracker(1), tracker(2), tracker(3)]);
    for (id, name) in [(1, "Lite"), (2, "Lite"), (3, "")] {
        hub.seat_player([id; 6], name);
    }
    let shown = |hub: &Hub| {
        [1, 2, 3].map(|id| {
            let shooter = Shooter::Tracker([id; 6]);
            (hub.name(shooter), hub.color(shooter))
        })
    };
    let before = shown(&hub);
    assert_eq!(
        before.clone().map(|(name, _)| name),
        ["Lite", "Lite 2", "Player 3"]
    );
    assert_eq!(
        before.clone().map(|(_, color)| color)[..],
        theme::PLAYERS[..3]
    );
    hub.trackers.clear();
    hub.seat_player([2; 6], "Lite");
    assert_eq!(shown(&hub), before);
}

#[test]
fn the_view_follows_a_lone_player_and_nobody_else() {
    let solo = Settings::default();
    let joined = Settings {
        mouse_player: true,
        ..solo.clone()
    };
    let off = Settings {
        window_effect: 0,
        ..solo.clone()
    };
    let mut away = tracker(2);
    away.aim.silent = 60.0;
    for (case, hub, settings, moves) in [
        ("one tracker", hub(vec![tracker(1)]), &solo, true),
        ("mouse joined", hub(vec![tracker(1)]), &joined, false),
        ("effect off", hub(vec![tracker(1)]), &off, false),
        (
            "three trackers",
            hub(vec![tracker(1), tracker(2), tracker(3)]),
            &solo,
            false,
        ),
        (
            "second tracker not aiming",
            hub(vec![tracker(1), away]),
            &solo,
            false,
        ),
    ] {
        for lean in [-1.0, 0.0, 1.0] {
            let eye = hub.eye(settings, lean).unwrap();
            assert_eq!(
                eye.distance(DESIGN_EYE) > 0.1,
                moves,
                "{case}, lean {lean}: {eye}"
            );
        }
    }
    assert!(hub(vec![]).eye(&solo, 1.0).unwrap().x > 0.1);
}

#[test]
fn the_view_holds_while_the_gun_is_lowered_and_then_returns_to_the_center() {
    let settings = Settings::default();
    let mut hub = hub(vec![tracker(1)]);
    let aimed = hub.trackers[0].aim.latest.unwrap();
    let following = hub.eye(&settings, 0.0);
    assert!(following.unwrap().distance(DESIGN_EYE) > 0.1);
    for (x, y, moves) in [
        (0.5, 1.4, true),
        (0.5, 1.6, false),
        (0.5, -0.6, false),
        (1.6, 0.5, false),
        (f32::NAN, 0.5, false),
    ] {
        let mut tracking = aimed;
        (tracking.aimpoint.x, tracking.aimpoint.y) = (x, y);
        hub.trackers[0].aim.away = 1.0;
        hub.trackers[0].aim.track(tracking);
        assert_eq!(hub.eye(&settings, 0.0).is_some(), moves, "({x}, {y})");
        assert_eq!(hub.trackers[0].aim.away == 0.0, moves, "({x}, {y})");
    }
    hub.trackers[0].aim.away = VIEW_HOLD;
    assert_eq!(hub.eye(&settings, 0.0), Some(DESIGN_EYE));
    hub.trackers[0].aim.track(aimed);
    assert_eq!(hub.eye(&settings, 0.0), following);
}

fn info(corners: [[f32; 2]; 4]) -> ScreenInfo {
    let mut info = ScreenInfo::default();
    for (bound, [x, y]) in info.bounds.iter_mut().zip(corners) {
        (bound.x, bound.y) = (x, y);
    }
    info
}

#[test]
fn a_screen_is_centered_with_y_up() {
    let glass = Glass::new(&info([[0.0, 0.0], [2.0, 0.0], [0.0, 1.0], [2.0, 1.0]])).unwrap();
    assert_eq!(
        glass,
        Glass {
            center: Vec3::new(1.0, -0.5, 0.0),
            size: Vec2::new(2.0, 1.0)
        }
    );
}

#[test]
fn the_eye_is_on_the_sight_line_and_tracers_start_below_it_on_the_players_side() {
    let glass = hub(vec![]).glass.unwrap();
    let tracking = tracker(1).aim.latest.unwrap();
    // World units are 0.8 per meter here, and the aimpoint is the origin.
    let sights = Vec3::new(0.8, 0.0, 1.6);
    let eye = glass.eye(&tracking, 0.6);
    assert!(
        eye.distance(sights + sights.normalize() * 0.48) < 1e-5,
        "{eye}"
    );
    let start = glass.tracer_start(&tracking);
    let side = Vec3::X * sights.normalize().x * 0.2;
    let expected = sights + sights.normalize() * 0.4 - Vec3::Y * 0.048 + side;
    assert!(start.distance(expected) < 1e-5, "{start}");
}

#[test]
fn an_empty_calibration_is_not_a_screen() {
    assert_eq!(Glass::new(&ScreenInfo::default()), None);
}
