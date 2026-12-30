use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::{
    AccessoryConnectionState, AccessoryInfo, AccessoryInfoMap, AccessoryProblem, AccessoryRadio,
    AccessoryRadioInfo, AccessoryType,
};
use odyssey_hub_common::device::DeviceGate;
use odyssey_protocol::v1::HostHello;
use odyssey_sim::{
    Command, DONGLE_UUID, Simulator, Target, UNIT_UUID, accessory_uuid, dongle_uuid, unit_uuid,
};
#[cfg(target_os = "linux")]
use odyssey_usb::find::bootloader_id;
use tokio_util::task::AbortOnDropHandle;

use super::*;
use crate::accessories::{AccessoryRadios, MarkerDemand, accessory_manager};
use crate::device_tasks::messages::{DeviceTaskMessage, DongleTaskMessage};

async fn next(messages: &mut mpsc::Receiver<Message>) -> Message {
    tokio::time::timeout(Duration::from_secs(5), messages.recv())
        .await
        .expect("the manager reports within the scan interval")
        .expect("the manager keeps running")
}

#[tokio::test]
async fn every_simulated_unit_and_dongle_is_managed_without_usb_discovery() {
    let simulator = Simulator::new();
    let control = simulator.handle();
    let (second_unit, second_dongle) = (unit_uuid(1), dongle_uuid(1));
    control
        .execute(Command::AddUnit { uuid: second_unit })
        .await
        .unwrap();
    control
        .execute(Command::AddDongle {
            uuid: second_dongle,
        })
        .await
        .unwrap();
    let (message_channel, mut messages) = mpsc::channel(64);
    let manager = tokio::spawn(device_tasks(
        message_channel,
        broadcast::channel(16).0,
        SavedSettings::default(),
        Simulation {
            simulator: Some(simulator),
            discovery: false,
        },
    ));

    for unit in [UNIT_UUID, second_unit] {
        control
            .execute_on(Target::unit(unit), Command::UnitUsb { plugged: true })
            .await
            .unwrap();
    }
    let mut units = HashSet::new();
    while units.len() < 2 {
        if let Message::Connect(device, _) = next(&mut messages).await {
            units.insert(device.uuid);
        }
    }
    assert_eq!(units, HashSet::from([UNIT_UUID, second_unit]));

    for dongle in [DONGLE_UUID, second_dongle] {
        control
            .execute_on(Target::dongle(dongle), Command::DongleUsb { plugged: true })
            .await
            .unwrap();
    }
    let mut dongles = HashSet::new();
    while dongles.len() < 2 {
        if let Message::DongleConnect(dongle, _) = next(&mut messages).await {
            dongles.insert(dongle.id);
        }
    }
    assert_eq!(
        dongles,
        HashSet::from(["SIM-53494d000002".to_owned(), "SIM-53494d000102".to_owned()])
    );

    control
        .execute(Command::RemoveUnit { uuid: second_unit })
        .await
        .unwrap();
    loop {
        if let Message::Disconnect(device) = next(&mut messages).await {
            assert_eq!(device.uuid, second_unit);
            break;
        }
    }
    manager.abort();
}

#[tokio::test]
async fn a_tracker_and_a_dongle_that_are_plugged_in_pair_without_a_pairing_window() {
    use odyssey_hub_server_interface::DonglePairing;
    use odyssey_protocol::control::ble_address;

    let simulator = Simulator::new();
    let control = simulator.handle();
    let (message_channel, mut messages) = mpsc::channel(64);
    let _manager = AbortOnDropHandle::new(tokio::spawn(device_tasks(
        message_channel,
        broadcast::channel(16).0,
        SavedSettings::default(),
        Simulation {
            simulator: Some(simulator),
            discovery: false,
        },
    )));
    for plug in [
        Command::UnitUsb { plugged: true },
        Command::DongleUsb { plugged: true },
    ] {
        control.execute(plug).await.unwrap();
    }
    let (mut unit, mut dongle) = (None, None);
    while unit.is_none() || dongle.is_none() {
        match next(&mut messages).await {
            Message::Connect(_, commands) => unit = Some(commands),
            Message::DongleConnect(_, commands) => dongle = Some(commands),
            _ => {}
        }
    }
    let (unit, dongle) = (unit.unwrap(), dongle.unwrap());
    let link = async || {
        let (reply, answer) = oneshot::channel();
        unit.send(DeviceTaskMessage::PairingLink { reply })
            .await
            .unwrap();
        answer.await.unwrap()
    };

    let (reply, answer) = oneshot::channel();
    let tracker = link().await.unwrap();
    dongle
        .send(DongleTaskMessage::PairTracker { tracker, reply })
        .await
        .unwrap();
    assert_eq!(answer.await.unwrap().unwrap(), DonglePairing::Paired);
    let address = ble_address(UNIT_UUID);
    loop {
        if let Message::DongleUpdate(dongle) = next(&mut messages).await
            && dongle.connected_devices == [address]
        {
            assert_eq!(dongle.bonded_trackers.len(), 1);
            assert_eq!(dongle.bonded_trackers[0].address, address);
            assert_eq!(dongle.bonded_trackers[0].name, "Odyssey Simulator");
            break;
        }
    }

    // The cable goes, and the tracker stays, through the dongle.
    control
        .execute(Command::UnitUsb { plugged: false })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while link().await.is_ok() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("without the cable there is nothing to pair over");
}

fn context(message_channel: mpsc::Sender<Message>) -> DeviceTaskContext {
    DeviceTaskContext::new(
        message_channel,
        broadcast::channel(16).0,
        SavedSettings::default(),
    )
}

/// A device at `address` as the system lists it. There is no such device, so opening it fails
/// at once.
#[cfg(target_os = "linux")]
fn listed(product_id: u16, address: u8, bootloader: bool) -> UsbDevice {
    let device = find::made_up::MadeUp {
        vendor_id: odyssey_protocol::USB_VENDOR_ID,
        product_id,
        serial: Some(&format!("0102030405{address:02X}")),
        address,
        dfu_protocol: Some(if bootloader { 2 } else { 1 }),
    };
    UsbDevice::from_info(device.info().expect("it is written")).expect("it is ours")
}

/// A tracker at `address`, or its bootloader.
#[cfg(target_os = "linux")]
fn listed_tracker(address: u8, bootloader: bool) -> UsbDevice {
    let id = ProductId::AtsPro as u16;
    let id = if bootloader { bootloader_id(id) } else { id };
    listed(id, address, bootloader)
}

/// Runs the manager on a fixed set of USB devices until `done`.
#[cfg(target_os = "linux")]
async fn scan_until<T>(
    manager: &mut UsbDeviceManager,
    devices: &[UsbDevice],
    done: impl Future<Output = T>,
) -> T {
    let scanning = async {
        loop {
            manager.scan(devices).await;
            manager.register_until_next_scan(None).await;
        }
    };
    tokio::select! {
        done = done => done,
        () = scanning => unreachable!("scans forever"),
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_tracker_that_hangs_or_panics_holds_up_no_other() {
    let simulator = Simulator::new();
    simulator
        .handle()
        .execute(Command::UnitUsb { plugged: true })
        .await
        .unwrap();
    let (message_channel, mut messages) = mpsc::channel(64);
    let mut manager = UsbDeviceManager::new(context(message_channel));
    manager.discovery = false;
    let hangs = listed_tracker(1, false);
    let panics = listed_tracker(2, false);
    let works = listed_tracker(3, false);
    let bootloader = listed_tracker(4, true);
    let unit = simulator.connect_unit_usb(UNIT_UUID).await;
    let probes = &mut manager.probes;
    probes.start(&usb_id(&hangs), std::future::pending());
    probes.start(&usb_id(&panics), async { panic!("a broken descriptor") });
    probes.start(&usb_id(&works), direct_usb::probe_session(unit));

    let mut devices = vec![hangs.clone(), panics, works, bootloader];
    let listed = scan_until(&mut manager, &devices, async {
        let mut listed = HashSet::new();
        while listed.len() < 2 {
            if let Message::Connect(device, _) | Message::Found(_, device) =
                next(&mut messages).await
            {
                listed.insert(device.uuid);
            }
        }
        listed
    })
    .await;
    assert_eq!(listed, HashSet::from([UNIT_UUID, [1, 2, 3, 4, 5, 4]]));

    // Both are unplugged while the first one still hangs.
    devices.truncate(2);
    let gone = scan_until(&mut manager, &devices, async {
        let mut gone = HashSet::new();
        while gone.len() < 2 {
            if let Message::Disconnect(Device { uuid, .. }) | Message::Lost(_, uuid) =
                next(&mut messages).await
            {
                gone.insert(uuid);
            }
        }
        gone
    })
    .await;
    assert_eq!(gone, listed);
    assert!(manager.probes.is_running(&usb_id(&hangs)));
    manager.scan(&[]).await;
    assert!(!manager.probes.is_running(&usb_id(&hangs)));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_bootloader_of_a_dongle_is_not_opened() {
    let mut manager = UsbDeviceManager::new(context(mpsc::channel(1).0));
    let dongle = ProductId::Mux as u16;
    let bootloader = listed(bootloader_id(dongle), 1, true);
    let factory_bootloader = listed(find::DONGLE_FACTORY_BOOTLOADER_ID, 2, true);
    manager.scan(&[bootloader, factory_bootloader]).await;
    assert!(manager.hubs.is_empty());
    manager.scan(&[listed(dongle, 3, false)]).await;
    assert_eq!(manager.hubs.len(), 1);
}

#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn a_bluetooth_service_that_never_answers_does_not_hold_up_the_scan() {
    let mut manager = UsbDeviceManager::new(context(mpsc::channel(1).0));
    manager.system_bluetooth = system_bluetooth::SystemBluetooth::hanging();
    for _ in 0..3 {
        tokio::time::timeout(Duration::from_secs(1), manager.scan(&[]))
            .await
            .expect("the scan doesn't wait for Bluetooth");
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_dongle_that_connects_is_listed_until_it_is_unplugged() {
    let simulator = Simulator::new();
    simulator
        .handle()
        .execute_on(
            Target::dongle(DONGLE_UUID),
            Command::DongleUsb { plugged: true },
        )
        .await
        .unwrap();
    let (message_channel, mut messages) = mpsc::channel(64);
    let (shutdown, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(async move {
        serve_dongle(
            || simulator.connect_dongle(DONGLE_UUID),
            "serial".to_owned(),
            context(message_channel),
            DeviceHandles::default(),
            shutdown_rx,
        )
        .await;
    });
    let Message::DongleConnect(dongle, _) = next(&mut messages).await else {
        panic!("expected DongleConnect");
    };
    assert_eq!(dongle.id, "serial");
    shutdown.send(()).expect("the task serves the dongle");
    loop {
        if let Message::DongleDisconnect(id) = next(&mut messages).await {
            assert_eq!(id, "serial");
            break;
        }
    }
    task.await.expect("the task ends");
}

/// Plugs in a dongle whose firmware has the protocol version `dongle`, paired with a tracker
/// whose firmware has `tracker`. Returns how the hub lists the dongle and, unless it is too new to
/// be asked for it, the tracker.
async fn listed_as(tracker: [u16; 3], dongle: [u16; 3]) -> (DongleState, Option<DeviceGate>) {
    let simulator = Simulator::new();
    for command in [
        Command::UnitProtocol { protocol: tracker },
        Command::DongleProtocol { protocol: dongle },
        Command::DongleUsb { plugged: true },
        Command::Pair { timeout_ms: 1000 },
    ] {
        let done = simulator.handle().execute(command).await;
        done.expect("the simulator runs");
    }
    let (message_channel, mut messages) = mpsc::channel(64);
    let (_shutdown, shutdown_rx) = oneshot::channel();
    let _task = AbortOnDropHandle::new(tokio::spawn(async move {
        serve_dongle(
            || simulator.connect_dongle(DONGLE_UUID),
            "serial".to_owned(),
            context(message_channel),
            DeviceHandles::default(),
            shutdown_rx,
        )
        .await;
    }));
    let Message::DongleConnect(dongle, _) = next(&mut messages).await else {
        panic!("expected DongleConnect");
    };
    if dongle.state == DongleState::DesktopUpdateRequired {
        return (dongle.state, None);
    }
    loop {
        let (tracker, is_served) = match next(&mut messages).await {
            Message::Connect(tracker, _) => (tracker, true),
            Message::Found(_, tracker) => (tracker, false),
            _ => continue,
        };
        assert_eq!(is_served, tracker.gate == DeviceGate::None);
        // Nothing is read from what a newer one says.
        if tracker.gate != DeviceGate::DesktopUpdateRequired {
            assert_eq!(tracker.uuid, UNIT_UUID);
            assert_ne!(tracker.firmware_version, [0; 3]);
        }
        return (dongle.state, Some(tracker.gate));
    }
}

#[tokio::test]
async fn only_the_device_from_another_protocol_family_is_to_be_updated() {
    let older = [0, 5, 0];
    let newer = |[major, minor, _]: [u16; 3]| [major, minor + 1, 0];
    let tracker = HostHello::TO_TRACKER.protocol;
    let dongle = HostHello::TO_DONGLE.protocol;
    let ready = |gate| (DongleState::Ready, Some(gate));
    let outdated = |gate| (DongleState::UpdateRequired, Some(gate));
    for (tracker, dongle, expected) in [
        (tracker, dongle, ready(DeviceGate::None)),
        (older, dongle, ready(DeviceGate::UpdateRequired)),
        (
            newer(tracker),
            dongle,
            ready(DeviceGate::DesktopUpdateRequired),
        ),
        (tracker, older, outdated(DeviceGate::DongleUpdateRequired)),
        (older, older, outdated(DeviceGate::UpdateRequired)),
        (
            newer(tracker),
            older,
            outdated(DeviceGate::DesktopUpdateRequired),
        ),
        (
            tracker,
            newer(dongle),
            (DongleState::DesktopUpdateRequired, None),
        ),
    ] {
        assert_eq!(
            listed_as(tracker, dongle).await,
            expected,
            "tracker {tracker:?}, dongle {dongle:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_dongle_that_never_answers_is_given_up_when_it_is_unplugged() {
    let (message_channel, mut messages) = mpsc::channel(1);
    let (shutdown, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(serve_dongle(
        std::future::pending,
        "serial".to_owned(),
        context(message_channel),
        DeviceHandles::default(),
        shutdown_rx,
    ));
    sleep(SLOW_CONNECT * 2).await;
    assert!(!task.is_finished(), "a slow dongle may still connect");
    shutdown.send(()).expect("the task waits for the dongle");
    task.await.expect("the task ends");
    assert!(messages.recv().await.is_none(), "it was never listed");
}

/// A simulated dongle, plugged in, and an accessory manager that uses it.
struct SimulatedDongle {
    control: odyssey_sim::SimulatorHandle,
    radio: AccessoryRadio,
    radios: AccessoryRadios,
    configured: tokio::sync::watch::Sender<AccessoryInfoMap>,
    demand: MarkerDemand,
    _tasks: tokio::task::JoinSet<()>,
}

impl SimulatedDongle {
    async fn new() -> Self {
        let simulator = Simulator::new();
        let control = simulator.handle();
        let (message_channel, mut messages) = mpsc::channel(64);
        let events = broadcast::channel(16).0;
        let mut tasks = tokio::task::JoinSet::new();
        let devices = device_tasks(
            message_channel,
            events.clone(),
            SavedSettings::default(),
            Simulation {
                simulator: Some(simulator),
                discovery: false,
            },
        );
        tasks.spawn(async move {
            let _ = devices.await;
        });
        control
            .execute(Command::DongleUsb { plugged: true })
            .await
            .expect("the simulator runs");
        let dongles = crate::dongle_list::DongleList::default();
        let (dongle, commands) = loop {
            if let Message::DongleConnect(dongle, commands) = next(&mut messages).await {
                break (dongle, commands);
            }
        };
        let radio = AccessoryRadio::Dongle {
            id: dongle.id.clone(),
        };
        dongles.upsert(dongle, commands);

        let demand = MarkerDemand::default();
        let (radios, commands) = AccessoryRadios::new();
        let (configured, info) = tokio::sync::watch::channel(HashMap::default());
        tasks.spawn(accessory_manager(
            events,
            info,
            tokio::sync::watch::Sender::default(),
            crate::device_list::DeviceList::default(),
            demand.subscribe(),
            dongles,
            radios.clone(),
            commands,
            false,
            tokio_util::sync::CancellationToken::new(),
        ));
        Self {
            control,
            radio,
            radios,
            configured,
            demand,
            _tasks: tasks,
        }
    }

    async fn wait_for(&self, what: &str, ready: impl Fn(&[AccessoryRadioInfo]) -> bool) {
        let mut radios = self.radios.snapshots.subscribe();
        tokio::time::timeout(
            Duration::from_secs(5),
            radios.wait_for(|radios| ready(radios)),
        )
        .await
        .unwrap_or_else(|_elapsed| panic!("{what}"))
        .expect("the accessory manager runs");
    }

    /// Puts `board` in pairing mode, pairs it and saves it for `screen`.
    async fn pair(&self, board: [u8; 6], screen: Option<ScreenId>) -> Result<(), AccessoryProblem> {
        self.control
            .execute(Command::MarkerPairing { uuid: board })
            .await
            .expect("the simulator has the board");
        self.wait_for("the dongle finds the board", |radios| {
            radios
                .iter()
                .any(|radio| radio.nearby.iter().any(|found| found.address == board))
        })
        .await;
        let info = AccessoryInfo {
            screen_id: screen,
            radio: self.radio.clone(),
            ..AccessoryInfo::with_defaults("Board", AccessoryType::MarkerControlBoard)
        };
        self.radios.enroll(board, info.clone()).await?;
        self.configured.send_modify(|configured| {
            configured.insert(board, info);
        });
        self.wait_for("the board tells its version", |radios| {
            radios
                .iter()
                .flat_map(|radio| &radio.connections)
                .any(|found| found.address == board && found.firmware_version.is_some())
        })
        .await;
        Ok(())
    }
}

#[tokio::test]
async fn a_simulated_marker_board_pairs_through_the_dongle_and_lights_on_demand() {
    const SCREEN: ScreenId = ScreenId::new(2);
    let board = accessory_uuid(0);
    let dongle = SimulatedDongle::new().await;
    dongle.pair(board, Some(SCREEN)).await.unwrap();
    let mut state = dongle.control.subscribe();
    for expected in [true, false] {
        let held = expected.then(|| dongle.demand.acquire(Some(SCREEN)));
        tokio::time::timeout(
            Duration::from_secs(5),
            state.wait_for(|state| state.accessory(board).unwrap().lit == expected),
        )
        .await
        .expect("the board follows the demand")
        .unwrap();
        drop(held);
    }
}

#[tokio::test]
async fn an_accessory_too_many_and_one_that_is_off_say_so() {
    use AccessoryConnectionState as State;
    use odyssey_protocol::accessory::ACCESSORY_CAPACITY;

    let dongle = SimulatedDongle::new().await;
    let sensors: Vec<_> = (10..)
        .map(accessory_uuid)
        .take(ACCESSORY_CAPACITY + 2)
        .collect();
    let off = sensors[0];
    for &uuid in &sensors {
        let kind = odyssey_sim::AccessoryKind::DryFireMag;
        for command in [
            Command::AddAccessory { uuid, kind },
            Command::AccessoryRange {
                uuid,
                in_range: uuid != off,
            },
        ] {
            dongle.control.execute(command).await.unwrap();
        }
    }
    dongle.configured.send_modify(|configured| {
        configured.extend(sensors.iter().map(|&uuid| {
            let info = AccessoryInfo {
                radio: dongle.radio.clone(),
                ..AccessoryInfo::with_defaults("Sensor", AccessoryType::DryFireMag)
            };
            (uuid, info)
        }));
    });
    let full = Some(AccessoryProblem::DongleFull);
    dongle
        .wait_for("one is too many and one is off", |radios| {
            let links = radios.iter().flat_map(|radio| &radio.connections);
            let links: Vec<_> = links.map(|link| (link.state, &link.problem)).collect();
            let count = |wanted| links.iter().filter(|link| **link == wanted).count();
            count((State::Connected, &None)) == ACCESSORY_CAPACITY
                && count((State::Failed, &full)) == 1
                && count((State::OutOfRange, &None)) == 1
        })
        .await;
}

#[tokio::test]
async fn a_full_dongle_gives_the_place_of_a_forgotten_board_to_a_new_one() {
    let dongle = SimulatedDongle::new().await;
    let boards: Vec<_> = (10..)
        .map(accessory_uuid)
        .take(odyssey_protocol::accessory::BOND_CAPACITY + 1)
        .collect();
    for &uuid in &boards {
        let kind = odyssey_sim::AccessoryKind::MarkerBoard;
        dongle
            .control
            .execute(Command::AddAccessory { uuid, kind })
            .await
            .unwrap();
    }
    let (&new, paired) = boards.split_last().unwrap();
    for &board in paired {
        dongle.pair(board, None).await.unwrap();
    }
    // Every board is still in use, so none loses its place.
    assert_eq!(
        dongle.pair(new, None).await,
        Err(AccessoryProblem::DonglePairingsFull)
    );

    let saved = dongle.configured.borrow().clone();
    let forgotten = paired[1];
    dongle.configured.send_modify(|configured| {
        configured.remove(&forgotten);
    });
    dongle.pair(new, None).await.unwrap();
    for &board in paired {
        assert_eq!(
            dongle.radios.reset_marker_mode(board, &saved).await.is_ok(),
            board != forgotten,
            "{board:02x?}"
        );
    }
}
