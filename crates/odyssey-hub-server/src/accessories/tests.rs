use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::DongleInfo;
use odyssey_hub_common::firmware_version::FirmwareVersion;

use super::*;
use crate::device_list::Finder;
use crate::device_list::tests::device;
use crate::device_tasks::DongleTaskMessage;

const LAST_SCREEN: ScreenId = ScreenId::new(odyssey_common::MAX_SCREEN_ID);

/// A dongle "test" that is played by whoever reads the receiver.
pub(super) fn listed_dongle() -> (DongleList, mpsc::Receiver<DongleTaskMessage>) {
    let list = DongleList::default();
    let (commands, incoming) = mpsc::channel(8);
    list.upsert(
        DongleInfo {
            id: "test".into(),
            protocol_version: [0; 3],
            firmware_version: [0; 3],
            firmware_identity: FirmwareVersion::default(),
            connected_devices: Vec::new(),
            bonded_trackers: Vec::new(),
            state: DongleState::Ready,
        },
        commands,
    );
    (list, incoming)
}

/// The next accessory command the dongle gets. Event subscriptions before it are answered, and
/// questions about its pairings the way an old dongle does.
pub(super) async fn next_command(
    incoming: &mut mpsc::Receiver<DongleTaskMessage>,
    events: &broadcast::Sender<wire::Event>,
) -> (
    wire::Command,
    oneshot::Sender<odyssey_usb::Result<wire::Reply>>,
) {
    loop {
        match incoming.recv().await.expect("the dongle stays listed") {
            DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                reply.send(Ok(events.subscribe())).unwrap();
            }
            DongleTaskMessage::ListAccessoryBonds { reply } => reply.send(Ok(None)).unwrap(),
            DongleTaskMessage::Accessory { command, reply } => return (command, reply),
            _ => panic!("unexpected dongle request"),
        }
    }
}

/// A session with the accessory at `[1; 6]` through the dongle "test" of [`listed_dongle`]. The
/// hub has saved `info` for it, and no game needs markers.
fn dongle_session(
    info: AccessoryInfo,
    list: DongleList,
) -> (
    SessionContext,
    watch::Sender<AccessoryInfoMap>,
    MarkerDemand,
) {
    let demand = MarkerDemand::default();
    let (info_sender, info_watch) = watch::channel(HashMap::from([([1; 6], info.clone())]));
    let context = SessionContext {
        address: [1; 6],
        generation: 1,
        info,
        backend: RadioBackend::Dongle(list, "test".into()),
        nearby: watch::channel(HashMap::new()).1,
        info_watch,
        demand: demand.subscribe(),
        updates: mpsc::channel(64).0,
        event_tx: broadcast::channel(4).0,
        device_list: DeviceList::default(),
        stop: CancellationToken::new(),
        shutdown: CancellationToken::new(),
    };
    (context, info_sender, demand)
}

fn manager_for_state_test(
    info: AccessoryInfoMap,
) -> (
    AccessoryManager,
    watch::Sender<AccessoryInfoMap>,
    MarkerDemand,
) {
    let (info_sender, info) = watch::channel(info);
    let demand = MarkerDemand::default();
    let (handle, commands) = AccessoryRadios::new();
    let (updates, events) = mpsc::channel(64);
    let plan = Plan::new(info.borrow().clone(), MarkerDemandCounts::default());
    (
        AccessoryManager {
            plan,
            radios: HashMap::new(),
            sessions: JoinSet::new(),
            running: HashMap::new(),
            info,
            demand: demand.subscribe(),
            handle,
            commands,
            events,
            updates,
            event_tx: broadcast::channel(4).0,
            map: watch::Sender::default(),
            device_list: DeviceList::default(),
            dongle_list: DongleList::default(),
            stop: CancellationToken::new(),
            retired: Vec::new(),
        },
        info_sender,
        demand,
    )
}

/// Gives the manager a radio that can be used, without looking for accessories on it.
fn add_radio(manager: &mut AccessoryManager, backend: RadioBackend) {
    let radio = AccessoryRadio::Native { id: "test".into() };
    let mut info = empty_radio(radio.clone(), "test".into());
    info.available = true;
    info.accessory_supported = true;
    info.is_default = true;
    manager.plan.add_radio(info);
    let stop = manager.stop.child_token();
    manager.radios.insert(
        radio,
        RadioWorker {
            available: true,
            backend,
            nearby: watch::Sender::new(HashMap::new()),
            task: tokio::spawn(stop.clone().cancelled_owned()),
            stop,
        },
    );
}

#[tokio::test]
async fn marker_idle_uses_no_radio_and_demand_wakes_then_acknowledges_off_before_disconnect() {
    let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    info.radio = AccessoryRadio::Dongle { id: "test".into() };
    info.screen_id = Some(LAST_SCREEN);
    let (list, mut incoming) = listed_dongle();
    let (mut context, _info_sender, demand) = dongle_session(info, list);
    let (updates, mut states) = mpsc::channel(16);
    context.updates = updates;
    let stop = context.stop.clone();
    let task = tokio::spawn(context.run());
    let state = states.recv().await.unwrap();
    assert!(matches!(
        state,
        RadioEvent::Connection {
            status: SessionStatus::Idle,
            ..
        }
    ));
    assert!(incoming.try_recv().is_err());
    let guard = demand.acquire(Some(LAST_SCREEN));
    let events = broadcast::channel(4).0;
    let subscription = time::timeout(Duration::from_millis(500), incoming.recv())
        .await
        .unwrap()
        .unwrap();
    match subscription {
        DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
            reply.send(Ok(events.subscribe())).unwrap();
        }
        _ => panic!("expected notification subscription"),
    }
    for expected in [
        wire::Command::Connect {
            address: [1; 6],
            profile: wire::Profile::MarkerControlBoard,
            enroll: false,
        },
        wire::Command::MarkerDemand {
            address: [1; 6],
            active: false,
        },
        wire::Command::MarkerDemand {
            address: [1; 6],
            active: true,
        },
    ] {
        let message = time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        match message {
            DongleTaskMessage::Accessory { command, reply } => {
                assert_eq!(command, expected);
                reply.send(Ok(wire::Reply::Done())).unwrap();
            }
            _ => panic!("expected accessory command"),
        }
    }
    // A board without an updater doesn't tell its version, and stays connected.
    let message = time::timeout(Duration::from_millis(500), incoming.recv())
        .await
        .unwrap()
        .unwrap();
    let DongleTaskMessage::MarkerOta { reply, .. } = message else {
        panic!("expected the version read");
    };
    let refusal = odyssey_usb::Error::Device(odyssey_protocol::v1::Error::Unsupported);
    reply.send(Err(refusal)).unwrap();
    drop(guard);
    for expected in [
        wire::Command::MarkerDemand {
            address: [1; 6],
            active: false,
        },
        wire::Command::Disconnect { address: [1; 6] },
    ] {
        let message = time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        match message {
            DongleTaskMessage::Accessory { command, reply } => {
                assert_eq!(command, expected);
                reply.send(Ok(wire::Reply::Done())).unwrap();
            }
            _ => panic!("expected accessory command"),
        }
    }
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn reset_marker_mode_connects_writes_auto_acknowledged_then_disconnects() {
    let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    info.radio = AccessoryRadio::Dongle { id: "test".into() };
    let (list, mut incoming) = listed_dongle();
    let (context, _info_sender, _demand) = dongle_session(info, list);
    let task = tokio::spawn(context.reset_marker_mode());
    let events = broadcast::channel(4).0;
    match time::timeout(Duration::from_millis(500), incoming.recv())
        .await
        .unwrap()
        .unwrap()
    {
        DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
            reply.send(Ok(events.subscribe())).unwrap();
        }
        _ => panic!("expected notification subscription"),
    }
    for expected in [
        wire::Command::Connect {
            address: [1; 6],
            profile: wire::Profile::MarkerControlBoard,
            enroll: false,
        },
        wire::Command::MarkerDemand {
            address: [1; 6],
            active: false,
        },
        wire::Command::MarkerMode {
            address: [1; 6],
            mode: marker_control::Mode::Auto,
        },
        wire::Command::MarkerDemand {
            address: [1; 6],
            active: false,
        },
        wire::Command::Disconnect { address: [1; 6] },
    ] {
        match time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap()
        {
            DongleTaskMessage::Accessory { command, reply } => {
                assert_eq!(command, expected);
                reply.send(Ok(wire::Reply::Done())).unwrap();
            }
            _ => panic!("expected accessory command"),
        }
    }
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_board_updated_over_usb_is_known_by_its_bluetooth_address() {
    let mut board = Device {
        dfu: DfuMode::Application,
        firmware_identity: "0.1.3".parse().unwrap(),
        ..assigned_device()
    };
    let address = [0xC6, 5, 4, 3, 2, 1];
    let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let (mut manager, _info_sender, _demand) =
        manager_for_state_test(HashMap::from([(address, info)]));
    let version = |manager: &AccessoryManager| {
        let (radios, _) = manager.plan.published();
        radios[0].connections[0].firmware_version.clone()
    };
    manager.apply(RadioEvent::MarkerUpdate {
        address,
        status: MarkerUpdateStatus {
            ota_version: Some("0.1.3".into()),
            problem: None,
        },
    });
    manager.device_list.add_found(Finder::Cable, board.clone());
    manager.look_at_usb();
    assert_eq!(version(&manager).as_deref(), Some("0.1.3"));

    board.firmware_identity = "0.1.4".parse().unwrap();
    manager.device_list.add_found(Finder::Cable, board);
    manager.look_at_usb();
    assert_eq!(version(&manager), None);
}

#[tokio::test(start_paused = true)]
async fn a_board_in_use_over_a_dongle_reports_its_version() {
    let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    info.radio = AccessoryRadio::Dongle { id: "test".into() };
    info.screen_id = Some(ScreenId::new(1));
    let (list, mut incoming) = listed_dongle();
    let (mut context, _info_sender, demand) = dongle_session(info, list);
    let _guard = demand.acquire(Some(ScreenId::new(1)));
    let (updates, mut reports) = mpsc::channel(64);
    context.updates = updates;
    let task = tokio::spawn(context.run());
    let events = broadcast::channel(4).0;
    let mut lit = false;
    let dongle = async {
        loop {
            match incoming.recv().await.expect("the dongle stays listed") {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::Accessory { command, reply } => {
                    lit |= matches!(command, wire::Command::MarkerDemand { active: true, .. });
                    reply.send(Ok(wire::Reply::Done())).unwrap();
                }
                DongleTaskMessage::MarkerOta { reply, .. } => {
                    assert!(lit, "the version doesn't hold up the markers");
                    let answer = odyssey_protocol::v1::MarkerOtaReply {
                        status: Some([0; odyssey_protocol::ota::STATUS_LEN]),
                        max_frame: 20,
                        firmware_version: "0.1.4".parse().unwrap(),
                    };
                    reply.send(Ok(answer)).unwrap();
                }
                _ => panic!("unexpected dongle request"),
            }
        }
    };
    let version = async {
        loop {
            if let Some(RadioEvent::MarkerUpdate { status, .. }) = reports.recv().await {
                return status.ota_version;
            }
        }
    };
    let version = tokio::select! {
        () = dongle => unreachable!(),
        version = time::timeout(Duration::from_secs(1), version) => version,
    };
    assert_eq!(version.expect("reported").as_deref(), Some("0.1.4"));
    task.abort();
}

/// The hub asks an old dongle again every second, and the answer stays the same.
#[tokio::test(start_paused = true)]
async fn what_is_wrong_with_a_dongle_stays_while_it_is_asked_again() {
    let (list, mut incoming) = listed_dongle();
    let (mut manager, _info_sender, _demand) = manager_for_state_test(HashMap::new());
    manager.dongle_list = list;
    let mut snapshots = manager.handle.snapshots.subscribe();
    let stop = manager.stop.clone();
    let updates = manager.updates.clone();
    let events = broadcast::channel(4).0;
    let dongle = async {
        for _ in 0..3 {
            updates
                .send(RadioEvent::Enumerated(Ok(Vec::new())))
                .await
                .unwrap();
            let (command, reply) = next_command(&mut incoming, &events).await;
            assert_eq!(command, wire::Command::Capabilities());
            let error = odyssey_usb::Error::Accessory(wire::Error::Unsupported);
            reply.send(Err(error)).unwrap();
            let (command, reply) = next_command(&mut incoming, &events).await;
            assert_eq!(command, wire::Command::Scan { enabled: false });
            reply.send(Ok(wire::Reply::Done())).unwrap();
            // The worker ends, and the hub hears why.
            time::sleep(Duration::from_secs(1)).await;
        }
        stop.cancel();
    };
    let watched = async {
        let mut seen = Vec::new();
        while snapshots.changed().await.is_ok() {
            let radios = snapshots.borrow_and_update().clone();
            let dongle = radios.into_iter().find(|radio| !radio.is_default);
            seen.push(dongle.and_then(|dongle| dongle.problem));
        }
        seen
    };
    let run = async {
        manager.run().await;
        drop(manager);
    };
    let ((), (), seen) = tokio::join!(dongle, run, watched);
    let known = seen.iter().skip_while(|problem| problem.is_none());
    let known: Vec<_> = known.flatten().collect();
    assert_eq!(known, [&AccessoryProblem::DongleOutdated], "{seen:?}");
}

#[tokio::test]
async fn sessions_keep_hearing_a_scan_that_was_started_again() {
    let (mut manager, _info_sender, _demand) = manager_for_state_test(HashMap::new());
    let radio = AccessoryRadio::Native { id: "test".into() };
    // The dongle is not listed, so each scan ends right away.
    let descriptor = RadioDescriptor {
        radio: radio.clone(),
        name: "test".into(),
        is_default: true,
        available: true,
        backend: RadioBackend::Dongle(DongleList::default(), "test".into()),
    };
    manager.apply(RadioEvent::Enumerated(Ok(vec![descriptor.clone()])));
    let session = manager.radios[&radio].nearby.subscribe();
    while !manager.radios[&radio].task.is_finished() {
        task::yield_now().await;
    }
    manager.apply(RadioEvent::Enumerated(Ok(vec![descriptor.clone()])));
    assert!(!manager.radios[&radio].task.is_finished());
    assert!(session.same_channel(&manager.radios[&radio].nearby.subscribe()));

    // What the radio found before it was turned off is out of date.
    manager.apply(RadioEvent::Enumerated(Ok(vec![RadioDescriptor {
        available: false,
        ..descriptor
    }])));
    assert!(!session.same_channel(&manager.radios[&radio].nearby.subscribe()));
    manager.stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn only_losing_its_own_screen_stops_a_boards_connect() {
    let address = [1; 6];
    let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    info.radio = AccessoryRadio::Dongle { id: "test".into() };
    info.screen_id = Some(ScreenId::new(1));
    let (list, mut incoming) = listed_dongle();
    let (context, _info_sender, demand) = dongle_session(info, list);
    let stop = context.stop.clone();
    let own = demand.acquire(Some(ScreenId::new(1)));
    let task = tokio::spawn(context.run());
    let events = broadcast::channel(4).0;
    let (command, _unanswered) = next_command(&mut incoming, &events).await;
    assert!(matches!(command, wire::Command::Connect { .. }));

    let other = demand.acquire(Some(ScreenId::new(0)));
    time::sleep(Duration::from_secs(1)).await;
    let same_screen = demand.acquire(Some(ScreenId::new(1)));
    time::sleep(Duration::from_secs(1)).await;
    drop((other, same_screen));
    time::sleep(Duration::from_secs(1)).await;
    assert!(incoming.try_recv().is_err(), "the connect goes on");

    drop(own);
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert_eq!(command, wire::Command::Disconnect { address });
    stop.cancel();
    drop(reply);
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn shots_count_when_the_same_radio_is_saved_under_another_name() {
    let address = [1; 6];
    let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
    info.assignment = std::num::NonZeroU64::new(u64::from_le_bytes([1, 2, 3, 4, 5, 6, 0, 0]));
    let mut saved = info.clone();
    saved.radio = AccessoryRadio::Native { id: "test".into() };
    let (list, mut incoming) = listed_dongle();
    let (mut context, info_sender, _demand) = dongle_session(info, list);
    info_sender.send_replace(HashMap::from([(address, saved)]));
    context
        .device_list
        .serve(assigned_device(), mpsc::channel(1).0);
    let (event_tx, mut impacts) = broadcast::channel(4);
    context.event_tx = event_tx;
    let stop = context.stop.clone();
    let task = tokio::spawn(context.run());
    let events = broadcast::channel(4).0;
    let (_, reply) = next_command(&mut incoming, &events).await;
    reply.send(Ok(wire::Reply::Done())).unwrap();
    let profile = wire::Profile::DryFireMag;
    events
        .send(wire::Event::Connected { address, profile })
        .unwrap();
    events
        .send(wire::Event::Notification {
            address,
            profile,
            data: odyssey_protocol::List::default(),
        })
        .unwrap();
    let impact = time::timeout(Duration::from_secs(1), impacts.recv())
        .await
        .expect("the shot is forwarded")
        .unwrap();
    assert!(matches!(
        impact,
        Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::ImpactEvent(_)))
    ));
    stop.cancel();
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert_eq!(command, wire::Command::Disconnect { address });
    reply.send(Ok(wire::Reply::Done())).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_accessory_that_paired_stays_paired_when_the_disconnect_fails() {
    let address = [1; 6];
    let info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
    let (list, mut incoming) = listed_dongle();
    let (context, _info_sender, _demand) = dongle_session(info, list);
    let task = tokio::spawn(context.enroll());
    let events = broadcast::channel(4).0;
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert!(matches!(
        command,
        wire::Command::Connect { enroll: true, .. }
    ));
    reply.send(Ok(wire::Reply::Done())).unwrap();
    events
        .send(wire::Event::Connected {
            address,
            profile: wire::Profile::DryFireMag,
        })
        .unwrap();
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert_eq!(command, wire::Command::Disconnect { address });
    reply
        .send(Err(odyssey_usb::Error::Accessory(
            wire::Error::NotConnected,
        )))
        .unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_marker_board_that_did_not_pair_is_only_disconnected() {
    let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let (list, mut incoming) = listed_dongle();
    let (context, _info_sender, _demand) = dongle_session(info, list);
    let task = tokio::spawn(context.enroll());
    let events = broadcast::channel(4).0;
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert!(matches!(
        command,
        wire::Command::Connect { enroll: true, .. }
    ));
    reply
        .send(Err(odyssey_usb::Error::Accessory(wire::Error::Timeout)))
        .unwrap();
    let (command, reply) = next_command(&mut incoming, &events).await;
    assert_eq!(command, wire::Command::Disconnect { address: [1; 6] });
    reply.send(Ok(wire::Reply::Done())).unwrap();
    task.await.unwrap().unwrap_err();
}

#[tokio::test(start_paused = true)]
async fn a_request_replaces_a_running_version_check() {
    let address = [1; 6];
    let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let configured = HashMap::from([(address, info)]);
    let (mut manager, _info_sender, _demand) = manager_for_state_test(configured.clone());
    let (list, mut incoming) = listed_dongle();
    add_radio(&mut manager, RadioBackend::Dongle(list, "test".into()));
    let handle = manager.handle.clone();
    let stop = manager.stop.clone();
    let running = tokio::spawn(async move { manager.run().await });

    let events = broadcast::channel(4).0;
    // The board is off, so the check's connect gets no answer.
    let _unanswered = loop {
        match incoming.recv().await.unwrap() {
            DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                reply.send(Ok(events.subscribe())).unwrap();
            }
            DongleTaskMessage::Accessory { command, reply } => {
                assert!(matches!(command, wire::Command::Connect { .. }));
                break reply;
            }
            _ => panic!("unexpected dongle request"),
        }
    };
    let asked = Instant::now();
    let mut reset =
        tokio::spawn(async move { handle.reset_marker_mode(address, &configured).await });
    let mut sent = Vec::new();
    let result = loop {
        tokio::select! {
            result = &mut reset => break result.unwrap(),
            message = incoming.recv() => match message.unwrap() {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::Accessory { command, reply } => {
                    sent.push(command);
                    let _ = reply.send(Ok(wire::Reply::Done()));
                }
                _ => panic!("unexpected dongle request"),
            },
        }
    };
    assert_eq!(result, Ok(()));
    assert!(asked.elapsed() < Duration::from_secs(1), "the check stops");
    assert_eq!(sent[0], wire::Command::Disconnect { address });
    assert!(sent.contains(&wire::Command::MarkerMode {
        address,
        mode: marker_control::Mode::Auto,
    }));
    stop.cancel();
    running.await.unwrap();
}

/// Serves a dongle that cannot reach the accessory, until the next connect attempt fails.
async fn fail_connect(
    incoming: &mut mpsc::Receiver<DongleTaskMessage>,
    events: &broadcast::Sender<wire::Event>,
) -> Instant {
    loop {
        match incoming.recv().await.expect("the session keeps running") {
            DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                reply.send(Ok(events.subscribe())).unwrap();
            }
            DongleTaskMessage::Accessory {
                command: wire::Command::Connect { .. },
                reply,
            } => {
                let _ = reply.send(Err(odyssey_usb::Error::Accessory(wire::Error::Timeout)));
                return Instant::now();
            }
            DongleTaskMessage::Accessory { reply, .. } => {
                let _ = reply.send(Ok(wire::Reply::Done()));
            }
            _ => panic!("unexpected dongle request"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn failing_sessions_back_off_until_the_accessory_advertises_again() {
    let address = [1; 6];
    let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
    info.radio = AccessoryRadio::Dongle { id: "test".into() };
    let (list, mut incoming) = listed_dongle();
    let (context, _info_sender, _demand) = dongle_session(info, list);
    let stop = context.stop.clone();
    let task = tokio::spawn(context.run());
    let events = broadcast::channel(4).0;
    let advertise = || {
        events
            .send(wire::Event::Discovered {
                address,
                profile: wire::Profile::DryFireMag,
                name: odyssey_protocol::List::default(),
            })
            .unwrap();
    };

    let mut last = fail_connect(&mut incoming, &events).await;
    for expected in [2, 4, 8, 15, 15] {
        let next = fail_connect(&mut incoming, &events).await;
        assert_eq!((next - last).as_secs(), expected);
        last = next;
    }

    // It advertises throughout, so it is in reach and refusing: the wait stands.
    for _ in 0..14 {
        time::timeout(Duration::from_secs(1), fail_connect(&mut incoming, &events))
            .await
            .unwrap_err();
        advertise();
    }
    let next = fail_connect(&mut incoming, &events).await;
    assert_eq!((next - last).as_secs(), 15);

    time::timeout(Duration::from_secs(5), fail_connect(&mut incoming, &events))
        .await
        .unwrap_err();
    advertise();
    let returned = fail_connect(&mut incoming, &events).await;
    assert_eq!((returned - next).as_secs(), 5);
    let after = fail_connect(&mut incoming, &events).await;
    assert_eq!((after - returned).as_secs(), 2);

    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn reset_marker_mode_rejects_non_marker_and_unknown_without_queueing_radio_work() {
    let (radios, mut commands) = AccessoryRadios::new();
    let configured = AccessoryInfoMap::from([
        (
            [1; 6],
            AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag),
        ),
        (
            [2; 6],
            AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard),
        ),
    ]);
    assert_eq!(
        radios.reset_marker_mode([1; 6], &configured).await,
        Err(MarkerRequestError::NotMarker)
    );
    assert_eq!(
        radios.reset_marker_mode([3; 6], &configured).await,
        Err(MarkerRequestError::NotConfigured)
    );
    assert!(commands.try_recv().is_err());
    drop(commands);
    assert!(matches!(
        radios.reset_marker_mode([2; 6], &configured).await,
        Err(MarkerRequestError::Failed(_))
    ));
}

/// Desktop shows a bar while the firmware goes to the board, and then how it ended.
#[tokio::test]
async fn an_update_ends_with_its_outcome_or_with_what_went_wrong() {
    let (radios, mut commands) = AccessoryRadios::new();
    let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let configured = AccessoryInfoMap::from([([2; 6], info)]);
    let mut started = async || {
        let version = semver::Version::new(1, 0, 0);
        let steps = radios.update_marker_ota([2; 6], &configured, version).await;
        let request = commands.try_recv().unwrap().request;
        let OneShotAction::MarkerOta {
            progress, outcome, ..
        } = request.action
        else {
            panic!("expected an update");
        };
        (steps.unwrap(), progress, outcome, request.reply)
    };
    let sending = |sent| Ok(MarkerUpdateStep::Sending { sent, total: 9 });

    let (steps, progress, outcome, reply) = started().await;
    let mut steps = std::pin::pin!(steps);
    for sent in [4, 9] {
        progress.send_replace((sent, 9));
        assert_eq!(steps.next().await, Some(sending(sent)));
    }
    let installed = MarkerUpdateStep::Installed("0.1.4".parse().unwrap());
    outcome.send(installed).unwrap();
    drop(progress);
    reply.send(Ok(AccessoryRadio::System)).unwrap();
    assert_eq!(steps.next().await, Some(Ok(installed)));
    assert_eq!(steps.next().await, None);

    let (steps, progress, outcome, reply) = started().await;
    progress.send_replace((4, 9));
    drop((progress, outcome));
    reply.send(Err(AccessoryProblem::BoardOutdated)).unwrap();
    let steps: Vec<_> = steps.collect().await;
    assert_eq!(steps, [sending(4), Err(AccessoryProblem::BoardOutdated)]);
}

fn assigned_device() -> Device {
    Device {
        uuid: [1, 2, 3, 4, 5, 6],
        ..device(0)
    }
}

fn forwarder(ty: AccessoryType) -> ShotForwarder {
    let (event_tx, _) = broadcast::channel(4);
    let (_, info_watch) = watch::channel(AccessoryInfoMap::new());
    ShotForwarder {
        device_list: DeviceList::default(),
        event_tx,
        info_watch,
        id: [0; 6],
        ty,
    }
}

#[test]
fn dry_fire_mag_notifies_on_every_shot_and_mantis_only_on_its_marker() {
    let dry_fire = forwarder(AccessoryType::DryFireMag);
    assert!(dry_fire.is_shot(&[]));
    assert!(dry_fire.is_shot(&[7, 7]));

    let mantis = forwarder(AccessoryType::MantisX);
    assert!(mantis.is_shot(&[MANTIS_SHOT_MARKER]));
    assert!(!mantis.is_shot(&[0]));
    assert!(!mantis.is_shot(&[MANTIS_SHOT_MARKER, 0]));
}

#[test]
fn marker_board_notifications_are_not_impacts() {
    let marker = forwarder(AccessoryType::MarkerControlBoard);
    assert!(!marker.is_shot(&[]));
    assert!(!marker.is_shot(&[MANTIS_SHOT_MARKER]));
}

#[test]
fn marker_demand_requires_screen_assignment_and_keeps_screen_groups_separate() {
    use odyssey_hub_common::accessory::AccessoryInfo;

    let demand = MarkerDemand::default();
    let counts = demand.subscribe();
    let scoped = demand.acquire(Some(LAST_SCREEN));
    let mut board = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let mut info = AccessoryInfoMap::from([([1; 6], board.clone())]);
    assert!(!marker_active([1; 6], &info, &counts.borrow()));
    board.screen_id = Some(LAST_SCREEN);
    info.insert([1; 6], board.clone());
    info.insert([2; 6], board);
    assert!(marker_active([1; 6], &info, &counts.borrow()));
    assert!(marker_active([2; 6], &info, &counts.borrow()));
    info.get_mut(&[2; 6]).unwrap().screen_id = Some(ScreenId::new(0));
    assert!(!marker_active([2; 6], &info, &counts.borrow()));
    let all = demand.acquire(None);
    assert!(marker_active([2; 6], &info, &counts.borrow()));
    drop(scoped);
    assert!(marker_active([1; 6], &info, &counts.borrow()));
    drop(all);
    assert!(!marker_active([1; 6], &info, &counts.borrow()));
    assert!(!marker_active([2; 6], &info, &counts.borrow()));
}

#[test]
fn a_shot_becomes_an_impact_on_the_assigned_device() {
    let device_list = DeviceList::default();
    device_list.serve(assigned_device(), mpsc::channel(1).0);

    let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
    info.assignment = std::num::NonZeroU64::new(u64::from_le_bytes([1, 2, 3, 4, 5, 6, 0, 0]));
    let (_info_sender, info_watch) = watch::channel(HashMap::from([([0; 6], info)]));
    let (event_tx, mut events) = broadcast::channel(4);
    let forwarder = ShotForwarder {
        device_list,
        event_tx,
        info_watch,
        id: [0; 6],
        ty: AccessoryType::DryFireMag,
    };

    forwarder.forward_impact();

    let Ok(Event::DeviceEvent(DeviceEvent(device, DeviceEventKind::ImpactEvent(impact)))) =
        events.try_recv()
    else {
        panic!("expected an impact event");
    };
    assert_eq!(device.uuid, [1, 2, 3, 4, 5, 6]);
    assert_eq!(impact.timestamp, ACCESSORY_IMPACT_TIMESTAMP);
}

#[test]
fn an_unassigned_accessory_forwards_nothing() {
    let forwarder = forwarder(AccessoryType::DryFireMag);
    let mut events = forwarder.event_tx.subscribe();
    forwarder.forward_impact();
    assert!(matches!(
        events.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
}
