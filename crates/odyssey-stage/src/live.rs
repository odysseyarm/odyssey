//! Drives a hub's simulator from a stage.
//!
//! [`SimFeed`] turns a running stage into simulator commands step by step, for a hub started
//! with `--sim`. [`scenario`] writes one tracker's run as a scenario file instead.

use std::collections::HashMap;
use std::ops::Range;

use odyssey_sim::surface::ScreenGeometry;
use odyssey_sim::{Command, DONGLE_UUID, ScenarioStep, Snapshot, Target, UNIT_UUID, Uuid};

use crate::StageError;
use crate::compiled::{Compiled, LinkReport};
use crate::pattern::Button;
use crate::radio::LinkQuality;
use crate::stage::{Device, DeviceKind};

const PAIRING_TIMEOUT_MS: u32 = 30_000;
/// Margin the link must regain before a simulated unit reconnects. Requiring
/// more than zero keeps a marginal link from flapping.
const REJOIN_MARGIN_DB: f64 = 3.0;

/// The staged moment the simulator should show at its own time `at_ms`
/// ([`Snapshot::time_ms`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cue {
    pub t_s: f64,
    pub at_ms: u64,
}

type Addressed = (Target, Command);
type Bound<'a> = Vec<(Uuid, &'a Device)>;

/// Turns the staged run into the commands a hub's simulator takes: which units
/// and dongles exist, where each tracker is, its button presses, and whether
/// its dongle can hear it.
#[derive(Debug, Default)]
pub struct SimFeed {
    prepared: bool,
    in_range: HashMap<Uuid, bool>,
    /// The dongle each unit was paired with or last seen on.
    dongle_of: HashMap<Uuid, Uuid>,
}

impl SimFeed {
    /// Returns the commands that bring the simulator to the stage at `t_s`.
    ///
    /// `snapshot` is the simulator's current state. The first call also makes the
    /// simulator's devices match the stage's and connects them. Trackers are
    /// posed as at `cue`, or at `t_s` at once without one. `played` is what the
    /// run went through since the previous call. Only presses in it are sent, so
    /// a loop repeats them and a scrub, an edit or a new connection does not.
    ///
    /// # Errors
    ///
    /// Returns an error if stage device, geometry, or simulated state is invalid.
    pub fn step(
        &mut self,
        compiled: &Compiled,
        snapshot: &Snapshot,
        t_s: f64,
        played: &[Range<f64>],
        cue: Option<Cue>,
    ) -> Result<Vec<Addressed>, StageError> {
        let (mut units, mut dongles): (Bound<'_>, Bound<'_>) = (Vec::new(), Vec::new());
        for (uuid, device) in compiled.stage().hub_devices() {
            match device.kind {
                DeviceKind::Tracker(_) => units.push((uuid, device)),
                DeviceKind::Dongle => dongles.push((uuid, device)),
            }
        }
        let mut commands = Vec::new();
        if units.is_empty() && dongles.is_empty() {
            return Ok(commands);
        }
        let links = compiled.links(t_s)?;
        if !std::mem::replace(&mut self.prepared, true) {
            self.prepare(&units, &dongles, &links, snapshot, &mut commands);
        }
        let posed_at = cue.map_or((t_s, None), |cue| (cue.t_s, Some(cue.at_ms)));
        let geometry = compiled.geometry()?;
        for (uuid, device) in &units {
            if let Some(dongle) = snapshot.unit(*uuid).and_then(|unit| unit.dongle) {
                self.dongle_of.insert(*uuid, dongle);
            }
            let target = self.target(*uuid);
            let radio = (!dongles.is_empty()).then(|| {
                let dongle = dongles
                    .iter()
                    .find(|(dongle, _)| target.dongle == Some(*dongle))
                    .map(|(_, device)| device.id.as_str());
                (links.as_slice(), dongle)
            });
            let mut in_range = self.in_range.get(uuid).copied();
            track(
                compiled,
                &geometry,
                device,
                target,
                radio,
                played,
                posed_at,
                &mut in_range,
                &mut commands,
            )?;
            if let Some(in_range) = in_range {
                self.in_range.insert(*uuid, in_range);
            }
        }
        Ok(commands)
    }

    /// The simulated unit and the dongle it belongs to.
    pub fn target(&self, unit: Uuid) -> Target {
        Target {
            unit: Some(unit),
            dongle: self.dongle_of.get(&unit).copied(),
        }
    }

    /// Makes the simulator's devices the stage's.
    ///
    /// Adds the missing devices, removes the others except the simulator's default unit and
    /// dongle, plugs the dongles in and pairs each tracker with the dongle that hears it best. A
    /// dongle holds one tracker, so later ones get what is left. Without a dongle a tracker is
    /// plugged in over USB.
    fn prepare(
        &mut self,
        units: &Bound<'_>,
        dongles: &Bound<'_>,
        links: &[LinkReport],
        snapshot: &Snapshot,
        out: &mut Vec<Addressed>,
    ) {
        let wanted =
            |uuid: Uuid, bound: &Bound<'_>| bound.iter().any(|(wanted, _)| *wanted == uuid);
        let all = Target::default();
        for (uuid, _) in units {
            if snapshot.unit(*uuid).is_none() {
                out.push((all, Command::AddUnit { uuid: *uuid }));
            }
        }
        for (uuid, _) in dongles {
            if snapshot.dongle(*uuid).is_none() {
                out.push((all, Command::AddDongle { uuid: *uuid }));
            }
        }
        for unit in &snapshot.units {
            if unit.uuid != UNIT_UUID && !wanted(unit.uuid, units) {
                out.push((all, Command::RemoveUnit { uuid: unit.uuid }));
            }
        }
        for dongle in &snapshot.dongles {
            if dongle.uuid != DONGLE_UUID && !wanted(dongle.uuid, dongles) {
                out.push((all, Command::RemoveDongle { uuid: dongle.uuid }));
            }
        }
        for (uuid, _) in dongles {
            if !snapshot.dongle(*uuid).is_some_and(|dongle| dongle.usb) {
                out.push((Target::dongle(*uuid), Command::DongleUsb { plugged: true }));
            }
        }
        let current = |unit: Uuid| {
            snapshot
                .unit(unit)
                .and_then(|unit| unit.dongle)
                .filter(|dongle| wanted(*dongle, dongles))
        };
        let mut free = dongles.clone();
        free.retain(|(dongle, _)| {
            units
                .iter()
                .all(|(unit, _)| current(*unit) != Some(*dongle))
        });
        for (uuid, device) in units {
            let strongest = links
                .iter()
                .filter(|link| link.endpoint == device.id)
                .filter_map(|link| {
                    free.iter()
                        .find(|(_, dongle)| dongle.id == link.dongle)
                        .map(|(dongle, _)| (*dongle, link.link.rssi_dbm))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(dongle, _)| dongle);
            let paired = current(*uuid);
            let wireless = paired.or(strongest).is_some();
            if snapshot.unit(*uuid).is_some_and(|unit| unit.usb) == wireless {
                out.push((Target::unit(*uuid), Command::UnitUsb { plugged: !wireless }));
            }
            if let (None, Some(dongle)) = (paired, strongest) {
                free.retain(|(uuid, _)| *uuid != dongle);
                self.dongle_of.insert(*uuid, dongle);
                out.push((
                    self.target(*uuid),
                    Command::Pair {
                        timeout_ms: PAIRING_TIMEOUT_MS,
                    },
                ));
            }
        }
    }
}

/// One tracker's commands: its presses in the `played` stretches of the run, posed
/// as at stage time `posed_at.0` for simulator time `posed_at.1`. `radio` is the stage's
/// links and the dongle the tracker belongs to. Without a dongle it is the one
/// that hears the tracker best.
#[expect(
    clippy::too_many_arguments,
    reason = "one tracker's step: where it is, whom it reports to, and what was already sent"
)]
fn track(
    compiled: &Compiled,
    geometry: &ScreenGeometry<'_>,
    device: &Device,
    target: Target,
    radio: Option<(&[LinkReport], Option<&str>)>,
    played: &[Range<f64>],
    (pose_t_s, at_ms): (f64, Option<u64>),
    in_range: &mut Option<bool>,
    out: &mut Vec<Addressed>,
) -> Result<(), StageError> {
    let tracker = device
        .tracker()
        .ok_or_else(|| StageError::NotATracker(device.id.clone()))?;
    let pose = compiled.pose(geometry, device, pose_t_s)?;
    let (position_m, orientation_xyzw) = compiled
        .stage()
        .display
        .simulator_pose(pose.position_m, pose.orientation_xyzw);
    out.push((
        target,
        Command::Pose {
            position_m,
            orientation_xyzw,
            at_ms,
        },
    ));
    for press in &tracker.presses {
        if played.iter().any(|stretch| stretch.contains(&press.at_s)) {
            out.push((
                target,
                match press.button {
                    Button::Trigger => Command::Shot,
                    Button::Pair => Command::Pair {
                        timeout_ms: PAIRING_TIMEOUT_MS,
                    },
                },
            ));
        }
    }
    let link = radio.and_then(|(links, dongle)| {
        links.iter().find(|link| {
            link.endpoint == device.id && dongle.map_or(link.best, |dongle| link.dongle == dongle)
        })
    });
    if let Some(link) = link {
        let reachable = match in_range {
            Some(true) => link.link.quality != LinkQuality::Lost,
            _ => link.link.margin_db >= REJOIN_MARGIN_DB,
        };
        if *in_range != Some(reachable) {
            *in_range = Some(reachable);
            out.push((
                target,
                Command::BleRange {
                    in_range: reachable,
                },
            ));
        }
    }
    Ok(())
}

/// One tracker's staged run as an `odyssey-sim-control --scenario` file for
/// the simulator's first unit: the display, then a pose every `interval_ms`,
/// with presses and range changes where they happen.
///
/// # Errors
///
/// Returns an error if interval, device, or display geometry is invalid.
pub fn scenario(
    compiled: &Compiled,
    device_id: &str,
    interval_ms: u64,
) -> Result<Vec<ScenarioStep>, StageError> {
    if !(10..=1000).contains(&interval_ms) {
        return Err(StageError::invalid("interval must be 10 to 1000 ms"));
    }
    let device = compiled.stage().device(device_id)?;
    let geometry = compiled.geometry()?;
    let duration_s = compiled.stage().duration_s;
    let duration_ms = (duration_s * 1000.0) as u64;
    let target = Target::default();
    let mut steps = Vec::new();
    if !compiled.stage().display.is_hub_screen() {
        steps.push(ScenarioStep {
            after_ms: 0,
            target,
            command: Command::Screens {
                screens: vec![compiled.screen().clone()],
            },
        });
    }
    let mut commands = Vec::new();
    let mut in_range = None;
    let (mut last_ms, mut from_s) = (0, 0.0);
    // The last step may be shorter, so that the scenario reaches the end of the run.
    for t_ms in (0..duration_ms)
        .step_by(interval_ms as usize)
        .chain([duration_ms])
    {
        let t_s = t_ms as f64 / 1000.0;
        let until_s = if t_ms == duration_ms { duration_s } else { t_s }.next_up();
        let links = compiled.links(t_s)?;
        track(
            compiled,
            &geometry,
            device,
            target,
            Some((&links, None)),
            &[from_s..until_s],
            (t_s, None),
            &mut in_range,
            &mut commands,
        )?;
        for (index, (target, command)) in commands.drain(..).enumerate() {
            steps.push(ScenarioStep {
                after_ms: if index == 0 { t_ms - last_ms } else { 0 },
                target,
                command,
            });
        }
        (last_ms, from_s) = (t_ms, until_s);
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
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
            .filter(|(_, command)| {
                !matches!(command, Command::Pose { .. } | Command::BleRange { .. })
            })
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
}
