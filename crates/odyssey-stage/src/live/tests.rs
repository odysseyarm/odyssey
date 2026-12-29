use odyssey_sim::{DongleState, UnitState, unit_uuid};

use super::*;
use crate::pattern::Press;
use crate::stage::{Binding, Stage};

/// The default stage with its tracker and dongle driving the hub.
fn bound_stage() -> Stage {
    let mut stage = Stage::default();
    for device in &mut stage.devices {
        device.binding = Binding::HubSim;
    }
    stage
}

/// A simulator as it starts: one unit and one dongle, both unplugged.
fn fresh() -> Snapshot {
    Snapshot {
        units: vec![UnitState {
            uuid: UNIT_UUID,
            ..UnitState::default()
        }],
        dongles: vec![DongleState {
            uuid: DONGLE_UUID,
            ..DongleState::default()
        }],
        ..Snapshot::default()
    }
}

fn with_presses(stage: &mut Stage, presses: Vec<Press>) {
    if let DeviceKind::Tracker(tracker) = &mut stage.devices[0].kind {
        tracker.presses = presses;
    }
}

#[test]
fn only_the_presses_the_run_played_are_sent() {
    let mut stage = bound_stage();
    let presses = [0.0, 1.0, 20.0].map(|at_s| Press {
        at_s,
        button: Button::Trigger,
    });
    with_presses(&mut stage, presses.into());
    let compiled = stage.compile().unwrap();
    let mut feed = SimFeed::default();
    let mut shots = |t_s, played: &[Range<f64>]| {
        feed.step(&compiled, &fresh(), t_s, played, None)
            .unwrap()
            .iter()
            .filter(|(_, command)| matches!(command, Command::Shot))
            .count()
    };
    // The first step after an edit, a scrub or a new connection.
    assert_eq!(shots(10.0, &[]), 0);
    assert_eq!(shots(0.5, &[0.0..0.5]), 1);
    assert_eq!(shots(1.0, &[0.5..1.0]), 0);
    assert_eq!(shots(1.5, &[1.0..1.5]), 1);
    // A loop.
    assert_eq!(shots(0.1, &[19.9..20.0_f64.next_up(), 0.0..0.1]), 2);
}

#[test]
fn walking_out_of_range_drops_the_link_and_walking_back_restores_it() {
    let mut stage = bound_stage();
    stage.radio.fading_db = 0.0;
    stage.radio.path_loss_exponent = 3.4;
    if let DeviceKind::Tracker(tracker) = &mut stage.devices[0].kind {
        tracker.movement = crate::pattern::Movement::Walk {
            to: [0.6, 0.3, -60.0],
            period_s: 20.0,
        };
    }
    let compiled = stage.compile().unwrap();
    let mut feed = SimFeed::default();
    let mut events = Vec::new();
    for step in 0..=40 {
        for (target, command) in feed
            .step(&compiled, &fresh(), f64::from(step) * 0.5, &[], None)
            .unwrap()
        {
            if let Command::BleRange { in_range } = command {
                assert_eq!(target.unit, Some(UNIT_UUID));
                events.push(in_range);
            }
        }
    }
    assert_eq!(events, [true, false, true]);
}

#[test]
fn a_dongle_gets_one_tracker_and_the_next_one_stays_on_usb() {
    let mut stage = bound_stage();
    let mut second = stage.devices[0].clone();
    second.id = "tracker-2".to_owned();
    stage.devices.push(second);
    let compiled = stage.compile().unwrap();
    let mut snapshot = fresh();
    snapshot.units.push(UnitState {
        uuid: unit_uuid(1),
        ..UnitState::default()
    });
    // Once with an unpaired dongle, and once with the second tracker already on it.
    for (paired, on_usb) in [(None, 1), (Some(1), 0)] {
        snapshot.units[1].dongle = paired.map(|_| DONGLE_UUID);
        let commands = SimFeed::default()
            .step(&compiled, &snapshot, 0.0, &[], None)
            .unwrap();
        let pairs: Vec<_> = commands
            .iter()
            .filter(|(_, command)| matches!(command, Command::Pair { .. }))
            .map(|(target, _)| (target.unit, target.dongle))
            .collect();
        let expected = [(Some(UNIT_UUID), Some(DONGLE_UUID))];
        assert_eq!(pairs, expected[..usize::from(paired.is_none())]);
        let plugged: Vec<_> = commands
            .iter()
            .filter(|(_, command)| matches!(command, Command::UnitUsb { plugged: true }))
            .map(|(target, _)| target.unit)
            .collect();
        assert_eq!(plugged, [Some(snapshot.units[on_usb].uuid)]);
    }
}

#[test]
fn the_first_step_makes_the_simulator_match_the_stage() {
    let mut stage = bound_stage();
    let mut second = stage.devices[0].clone();
    second.id = "tracker-2".to_owned();
    stage.devices.push(second);
    let compiled = stage.compile().unwrap();
    let mut snapshot = fresh();
    snapshot.units[0].usb = true;
    snapshot.units.push(UnitState {
        uuid: unit_uuid(5),
        ..UnitState::default()
    });
    let mut feed = SimFeed::default();
    let setup: Vec<String> = feed
        .step(&compiled, &snapshot, 0.0, &[], None)
        .unwrap()
        .iter()
        .filter(|(_, command)| !matches!(command, Command::Pose { .. } | Command::BleRange { .. }))
        .map(|(target, command)| {
            let unit = target.unit.map_or(0, |unit| unit[4] + 1);
            let json = serde_json::to_value(command).unwrap();
            format!("{unit}:{}", json["type"].as_str().unwrap())
        })
        .collect();
    assert_eq!(
        setup,
        [
            "0:add_unit",
            "0:remove_unit",
            "0:dongle_usb",
            // The first unit was on USB. With a dongle staged it goes wireless.
            "1:unit_usb",
            "1:pair",
            // The dongle holds one tracker, so the second one is plugged in.
            "2:unit_usb",
        ]
    );
    assert_eq!(feed.target(UNIT_UUID).dongle, Some(DONGLE_UUID));
    assert_eq!(feed.target(unit_uuid(1)).dongle, None);
    let cue = Cue {
        t_s: 0.2,
        at_ms: 1234,
    };
    let later = feed
        .step(&compiled, &snapshot, 0.1, &[0.0..0.1], Some(cue))
        .unwrap();
    assert!(later.iter().all(|(_, command)| matches!(
        command,
        Command::Pose {
            at_ms: Some(1234),
            ..
        }
    )));
    assert_eq!(later.len(), 2);
}

#[test]
fn a_tracker_without_a_staged_dongle_is_plugged_in_over_usb() {
    let mut stage = Stage::default();
    stage.devices[0].binding = Binding::HubSim;
    let compiled = stage.compile().unwrap();
    let commands = SimFeed::default()
        .step(&compiled, &fresh(), 0.0, &[], None)
        .unwrap();
    assert!(matches!(
        commands[0],
        (target, Command::UnitUsb { plugged: true }) if target.unit == Some(UNIT_UUID)
    ));
    assert!(matches!(commands[1].1, Command::Pose { .. }));
    assert_eq!(commands.len(), 2);
}

#[test]
fn scenario_spans_the_run_and_keeps_each_press_once() {
    for duration_s in [2.0, 2.05] {
        let mut stage = Stage {
            duration_s,
            ..Stage::default()
        };
        let presses = [0.0, 0.95, 1.0, duration_s, 3.0].map(|at_s| Press {
            at_s,
            button: Button::Trigger,
        });
        with_presses(&mut stage, presses.into());
        let steps = scenario(&stage.compile().unwrap(), "tracker-1", 100).unwrap();
        assert!(matches!(steps[0].command, Command::Screens { .. }));
        let mut at_ms = 0;
        let mut shots = Vec::new();
        for step in &steps {
            at_ms += step.after_ms;
            if matches!(step.command, Command::Shot) {
                shots.push(at_ms);
            }
        }
        let end_ms = (duration_s * 1000.0) as u64;
        assert_eq!(at_ms, end_ms);
        // A press after the end of the run never happens.
        assert_eq!(shots, [0, 1000, 1000, end_ms]);
    }
    scenario(&Stage::default().compile().unwrap(), "tracker-1", 5)
        .expect_err("a run shorter than its presses is refused");
}
