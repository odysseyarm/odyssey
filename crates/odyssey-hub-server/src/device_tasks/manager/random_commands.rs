//! Random cables, pairings and ranges against the simulator, to find orders of events that nobody
//! thought of.
//!
//! Each seed plays its own commands. Then everything is plugged in and in range again, and a
//! simulated minute later the device list has to say what is true. The workflow
//! `random-commands.yml` runs this every day with new seeds. A failure belongs in a test of its own,
//! with only the commands that it takes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use odyssey_protocol::control::ble_address;
use odyssey_sim::{Command, DONGLE_UUID, Simulator, Target, UNIT_UUID, dongle_uuid, unit_uuid};
use rand::rngs::StdRng;
use rand::seq::IndexedRandom as _;
use rand::{Rng as _, SeedableRng as _};
use tokio::sync::watch;
use tokio_util::task::AbortOnDropHandle;

use super::*;
use crate::device_list::DeviceList;
use crate::dongle_list::DongleList;
use crate::message_forwarder::MessageForwarder;

const COMMANDS: usize = 30;

/// Which trackers have reports coming in, and the Bluetooth addresses of those each dongle has.
#[derive(Debug, PartialEq)]
struct Links {
    trackers: BTreeMap<DeviceAddress, bool>,
    dongles: BTreeMap<String, Vec<DeviceAddress>>,
}

fn random_command(rng: &mut StdRng) -> Command {
    match rng.random_range(0..8) {
        0 | 1 => Command::UnitUsb {
            plugged: rng.random(),
        },
        2 | 3 => Command::DongleUsb {
            plugged: rng.random_ratio(2, 3),
        },
        4 | 5 => Command::BleRange {
            in_range: rng.random(),
        },
        6 => Command::Pair { timeout_ms: 1_000 },
        _ => Command::CancelPairing,
    }
}

/// Plays the commands of `seed`. Fails with them when the lists are wrong in the end.
async fn play(seed: u64) -> Result<(), String> {
    let mut rng = StdRng::seed_from_u64(seed);
    let simulator = Simulator::new();
    let control = simulator.handle();
    let units = [UNIT_UUID, unit_uuid(1)];
    let dongles = [DONGLE_UUID, dongle_uuid(1)];
    for new in [
        Command::AddUnit { uuid: units[1] },
        Command::AddDongle { uuid: dongles[1] },
        // Without markers in view there is no aim to work out, which takes most of the time.
        Command::Screens { screens: vec![] },
    ] {
        control.execute(new).await.expect("the simulator adds it");
    }

    let (message_channel, mut messages) = mpsc::channel(64);
    let (device_list, dongle_list) = (DeviceList::default(), DongleList::default());
    let forwarder = MessageForwarder {
        device_list: device_list.clone(),
        dongle_list: dongle_list.clone(),
        device_list_changed: watch::Sender::new(()),
        dongle_list_changed: watch::Sender::new(()),
    };
    let _forwarding = AbortOnDropHandle::new(tokio::spawn(async move {
        while let Some(message) = messages.recv().await {
            forwarder.forward(message);
        }
    }));
    let _manager = AbortOnDropHandle::new(tokio::spawn(device_tasks(
        message_channel,
        broadcast::channel(16).0,
        SavedSettings::default(),
        Simulation {
            simulator: Some(simulator),
            discovery: false,
        },
    )));

    let mut played = String::new();
    for _ in 0..COMMANDS {
        let target = Target {
            unit: units.choose(&mut rng).copied(),
            dongle: dongles.choose(&mut rng).copied(),
        };
        let command = random_command(&mut rng);
        let pause = *[0, 5, 50, 300, 1_500, 4_000]
            .choose(&mut rng)
            .expect("not empty");
        // The simulator refuses some, such as pairing with a dongle that is unplugged.
        let result = control.execute_on(target, command.clone()).await;
        let _ = writeln!(played, "{target:02x?} {command:?}: {result:?}, {pause} ms");
        sleep(Duration::from_millis(pause)).await;
    }

    for (unit, dongle) in units.into_iter().zip(dongles) {
        let target = Target {
            unit: Some(unit),
            dongle: Some(dongle),
        };
        for command in [
            Command::DongleUsb { plugged: true },
            Command::BleRange { in_range: true },
        ] {
            control
                .execute_on(target, command)
                .await
                .expect("both exist");
        }
    }
    sleep(Duration::from_secs(60)).await;

    let truth = control.snapshot();
    let expected = Links {
        trackers: truth
            .units
            .iter()
            .filter(|unit| unit.usb || unit.dongle.is_some())
            .map(|unit| (unit.uuid, true))
            .collect(),
        dongles: dongles
            .map(|dongle| {
                let connected = truth
                    .units
                    .iter()
                    .filter(|unit| unit.dongle == Some(dongle));
                (
                    format!("SIM-{}", odyssey_sim::uuid_text::format(&dongle)),
                    connected.map(|unit| ble_address(unit.uuid)).collect(),
                )
            })
            .into(),
    };
    let listed = Links {
        trackers: device_list
            .snapshot()
            .iter()
            .map(
                |Device {
                     uuid,
                     events_connected,
                     ..
                 }| (*uuid, *events_connected),
            )
            .collect(),
        dongles: dongle_list
            .snapshot()
            .into_iter()
            .map(|dongle| (dongle.id, dongle.connected_devices))
            .collect(),
    };
    if listed == expected {
        return Ok(());
    }
    Err(format!(
        "seed {seed}\nexpected {expected:02x?}\nlisted {listed:02x?}\nafter\n{played}"
    ))
}

/// `ODYSSEY_SEED` repeats one seed. Otherwise, new ones run for `ODYSSEY_SECONDS`, or a minute.
#[test]
#[ignore = "random, so it isn't for pull requests"]
fn the_lists_are_right_after_random_commands() {
    let number = |name| std::env::var(name).ok().map(|value| value.parse().unwrap());
    let one_seed: Option<u64> = number("ODYSSEY_SEED");
    let end =
        std::time::Instant::now() + Duration::from_secs(number("ODYSSEY_SECONDS").unwrap_or(60));
    let next_seed = AtomicU64::new(one_seed.unwrap_or_else(rand::random));
    let first_seed = next_seed.load(Ordering::Relaxed);
    let threads = one_seed.map_or_else(
        || std::thread::available_parallelism().map_or(1, usize::from),
        |_| 1,
    );
    let run = || {
        loop {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap();
            let seed = next_seed.fetch_add(1, Ordering::Relaxed);
            runtime.block_on(play(seed))?;
            if one_seed.is_some() || std::time::Instant::now() > end {
                return Ok::<_, String>(());
            }
        }
    };
    let results = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(run)).collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    let played = next_seed.load(Ordering::Relaxed).wrapping_sub(first_seed);
    println!(
        "played seeds {first_seed} to {}",
        first_seed.wrapping_add(played - 1)
    );
    for result in results {
        result.unwrap_or_else(|error| panic!("{error}"));
    }
}
