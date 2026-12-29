use super::super::tests::{listed_dongle, next_command};
use super::*;

fn discovered(address: [u8; 6], profile: Profile) -> Event {
    Event::Discovered {
        address,
        profile,
        name: List::default(),
    }
}

async fn dongle_link(list: DongleList, address: [u8; 6]) -> Link {
    RadioBackend::Dongle(list, "test".into())
        .link(address, &mut watch::channel(HashMap::new()).1)
        .await
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_failed_attempt_does_not_end_the_link_that_opens_after_it() {
    let address = [1; 6];
    let profile = Profile::DryFireMag;
    let (list, mut incoming) = listed_dongle();
    let events = broadcast::channel(16).0;
    let dongle = async {
        let (_, reply) = next_command(&mut incoming, &events).await;
        let error = accessory::Error::Disconnected;
        reply
            .send(Err(odyssey_usb::Error::Accessory(error)))
            .unwrap();
        events.send(Event::Error { address, error }).unwrap();
        events.send(Event::Disconnected { address }).unwrap();
        let (_, reply) = next_command(&mut incoming, &events).await;
        reply.send(Ok(Reply::Done())).unwrap();
        events.send(Event::Connected { address, profile }).unwrap();
        events
            .send(Event::Notification {
                address,
                profile,
                data: List::default(),
            })
            .unwrap();
        events.send(Event::Disconnected { address }).unwrap();
    };
    let info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
    let session = async {
        let mut link = dongle_link(list, address).await;
        link.connect(&info, LinkPurpose::Use).await.unwrap();
        assert_eq!(link.notification(info.ty).await, Ok(Vec::new()));
        assert_eq!(
            link.notification(info.ty).await,
            Err("Accessory disconnected".into())
        );
    };
    tokio::join!(dongle, session);
}

#[tokio::test(start_paused = true)]
async fn a_board_the_dongle_can_only_update_asks_for_the_update() {
    let (list, mut incoming) = listed_dongle();
    let events = broadcast::channel(16).0;
    let dongle = async {
        let (_, reply) = next_command(&mut incoming, &events).await;
        reply.send(Ok(Reply::Done())).unwrap();
        let (command, reply) = next_command(&mut incoming, &events).await;
        assert!(matches!(command, Command::MarkerDemand { .. }));
        reply
            .send(Err(odyssey_usb::Error::Accessory(
                accessory::Error::Unsupported,
            )))
            .unwrap();
    };
    let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
    let session = async {
        let mut link = dongle_link(list, [1; 6]).await;
        link.connect(&info, LinkPurpose::Use).await
    };
    let ((), connected) = tokio::join!(dongle, session);
    assert_eq!(connected, Err(MARKER_MISMATCH_ADVICE.into()));
}

#[tokio::test(start_paused = true)]
async fn discovery_goes_on_after_more_advertisements_than_it_could_read() {
    let (list, mut incoming) = listed_dongle();
    let advertisements = broadcast::channel(2).0;
    let (events, mut published) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(discover_dongle(list, "test".into(), events, cancel.clone()));
    for _ in 0..3 {
        let (command, reply) = next_command(&mut incoming, &advertisements).await;
        reply
            .send(Ok(match command {
                Command::Capabilities() => Reply::Capabilities(Capabilities {
                    total_capacity: 4,
                    tracker_capacity: 1,
                    accessory_capacity: 3,
                    connected_trackers: 0,
                    connected_accessories: 0,
                    connecting_accessories: 0,
                }),
                _ => Reply::Done(),
            }))
            .unwrap();
    }
    // All of them arrive before the task runs again.
    for address in 1..=5 {
        advertisements
            .send(discovered([address; 6], Profile::DryFireMag))
            .unwrap();
    }
    let last = loop {
        match published.recv().await.unwrap() {
            RadioEvent::Discovery { nearby, .. } => {
                if nearby.len() == 2 {
                    break nearby;
                }
            }
            RadioEvent::RadioError { error, .. } => panic!("discovery ended: {error}"),
            _ => {}
        }
    };
    assert!(last.iter().any(|accessory| accessory.address == [5; 6]));
    cancel.cancel();
    let (command, reply) = next_command(&mut incoming, &advertisements).await;
    assert_eq!(command, Command::Scan { enabled: false });
    reply.send(Ok(Reply::Done())).unwrap();
    task.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn what_a_dongle_no_longer_hears_leaves_the_list() {
    let (mag, board) = ([1; 6], [2; 6]);
    let profile = Profile::MarkerControlBoard;
    let mut windows = PairingWindows::default();
    let mut nearby = Nearby::default();
    assert!(nearby.hear(discovered(mag, Profile::DryFireMag), &mut windows));
    assert!(nearby.hear(discovered(board, profile), &mut windows));
    nearby.hear(
        Event::Connected {
            address: board,
            profile,
        },
        &mut windows,
    );
    tokio::time::advance(NEARBY_TIMEOUT / 2).await;
    assert!(!nearby.forget_unheard());
    assert!(nearby.hear(discovered(mag, Profile::DryFireMag), &mut windows));
    tokio::time::advance(NEARBY_TIMEOUT / 2).await;
    assert!(!nearby.forget_unheard());
    tokio::time::advance(NEARBY_TIMEOUT / 2).await;
    assert!(nearby.forget_unheard());
    assert_eq!(nearby.accessories.keys().collect::<Vec<_>>(), [&board]);

    // A board doesn't advertise while it is connected, so its time starts at the end of that.
    nearby.hear(Event::Disconnected { address: board }, &mut windows);
    tokio::time::advance(NEARBY_TIMEOUT / 2).await;
    assert!(!nearby.forget_unheard());
    nearby.hear(Event::Disconnected { address: board }, &mut windows);
    tokio::time::advance(NEARBY_TIMEOUT / 2).await;
    assert!(nearby.forget_unheard());
    assert!(nearby.accessories.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_link_that_closes_silently_is_noticed() {
    let started = tokio::time::Instant::now();
    let closes = started + LINK_CHECK_INTERVAL * 3;
    let lost = link_lost(|| async { Ok(tokio::time::Instant::now() < closes) }).await;
    assert_eq!(lost, "Accessory disconnected");
    assert_eq!(started.elapsed(), LINK_CHECK_INTERVAL * 3);
    let lost = link_lost(|| async { Err("no reply".into()) }).await;
    assert_eq!(lost, "no reply");
}

#[test]
fn marker_agreement_checks_identity_and_protocol_but_not_the_tracker_schema() {
    use odyssey_protocol::v1::{Capabilities, Hello};

    let identity: FirmwareVersion = "0.1.4-nightly.20261210.t103752.gf6829a8826cc"
        .parse()
        .unwrap();
    let hello = Hello::new(
        DeviceKind::MarkerBoard,
        0,
        [0; 6],
        identity,
        Capabilities::default(),
        MAX_HELLO_TRANSFER as u16,
    );
    let encode = |hello, key| {
        let mut buffer = [0; MAX_HELLO_TRANSFER];
        let mut writer = Writer::new(&mut buffer, MAX_HELLO_TRANSFER);
        writer
            .push(&UnitMsg::Response {
                id: 1,
                key,
                result: Ok(Response::Hello(hello)),
            })
            .unwrap();
        writer.finish().to_vec()
    };
    let response = encode(hello.clone(), HELLO_KEY);
    let parsed = parse_marker_hello(&response).unwrap();
    assert_eq!(parsed.firmware_version, identity);
    check_marker_protocol(&parsed, LinkPurpose::Use).unwrap();
    parse_marker_hello(&encode(hello.clone(), [0; 4])).unwrap_err();
    let mut different_tracker_layout = hello.clone();
    different_tracker_layout.data_schema_hash[0] ^= 1;
    let parsed = parse_marker_hello(&encode(different_tracker_layout, HELLO_KEY)).unwrap();
    check_marker_protocol(&parsed, LinkPurpose::Use).unwrap();
    let mut tracker = hello.clone();
    tracker.kind = DeviceKind::Tracker;
    parse_marker_hello(&encode(tracker, HELLO_KEY)).unwrap_err();
    parse_marker_hello(&response[..response.len() - 1]).unwrap_err();
    let mut duplicate = response.clone();
    duplicate.extend_from_slice(&response);
    parse_marker_hello(&duplicate).unwrap_err();
    let mut older = hello.clone();
    older.protocol = [0, 5, 9];
    let parsed = parse_marker_hello(&encode(older.clone(), HELLO_KEY)).unwrap();
    assert_eq!(parsed.firmware_version, identity);
    check_marker_protocol(&parsed, LinkPurpose::Update).unwrap_err();
    check_marker_protocol(&parsed, LinkPurpose::Use).unwrap_err();
    older.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    let ota = parse_marker_hello(&encode(older, HELLO_KEY)).unwrap();
    check_marker_protocol(&ota, LinkPurpose::Update).unwrap();
    check_marker_protocol(&ota, LinkPurpose::Use).unwrap_err();
    assert_eq!(
        marker_update_advice(&ota),
        Some(
            "Marker board needs a firmware update. Connect it by USB and select Install update in Devices."
        )
    );
    let mut newer = hello;
    newer.protocol = [u16::MAX, 0, 0];
    let newer = parse_marker_hello(&encode(newer, HELLO_KEY)).unwrap();
    assert_eq!(
        marker_update_advice(&newer),
        Some("Update Odyssey to use this marker board.")
    );
}

#[test]
fn discovery_names_merge_per_address_and_radio() {
    let mut nearby = HashMap::new();
    let address = [1; 6];
    let other_address = [2; 6];

    cache_discovery(&mut nearby, address, Profile::DryFireMag, b"");
    assert_eq!(
        nearby[&address],
        DiscoveredAccessory {
            address,
            name: String::new(),
            ty: AccessoryType::DryFireMag,
            pairing_window_expires_at_ms: None,
        }
    );
    cache_discovery(&mut nearby, address, Profile::DryFireMag, b"mag");
    assert_eq!(nearby[&address].name, "mag");
    cache_discovery(&mut nearby, other_address, Profile::MarkerControlBoard, b"");
    cache_discovery(&mut nearby, address, Profile::DryFireMag, b"");
    assert_eq!(
        nearby[&address],
        DiscoveredAccessory {
            address,
            name: "mag".into(),
            ty: AccessoryType::DryFireMag,
            pairing_window_expires_at_ms: None,
        }
    );
    cache_discovery(&mut nearby, address, Profile::MantisX, b"renamed");
    assert_eq!(
        nearby[&address],
        DiscoveredAccessory {
            address,
            name: "renamed".into(),
            ty: AccessoryType::MantisX,
            pairing_window_expires_at_ms: None,
        }
    );
    assert_eq!(
        nearby[&other_address],
        DiscoveredAccessory {
            address: other_address,
            name: String::new(),
            ty: AccessoryType::MarkerControlBoard,
            pairing_window_expires_at_ms: None,
        }
    );

    let mut other_radio = HashMap::new();
    cache_discovery(&mut other_radio, address, Profile::DryFireMag, b"");
    assert_eq!(other_radio[&address].name, "");
    assert_eq!(nearby[&address].name, "renamed");
}

#[test]
fn pairing_deadlines_reject_invalid_values_and_never_renew_identical_seconds() {
    let mut windows = PairingWindows::default();
    let address = [1; 6];
    assert_eq!(windows.update(address, 181, 1000), None);
    assert_eq!(windows.update(address, 180, 1000), Some(181_000));
    for now in [2000, 181_000, u64::MAX] {
        assert_eq!(windows.update(address, 180, now), Some(181_000));
    }
    assert_eq!(windows.update(address, 29, 3000), Some(32_000));
    assert_eq!(windows.update(address, 30, 4000), Some(34_000));
    assert_eq!(windows.update(address, 0, 5000), Some(0));
    assert_eq!(windows.update(address, 0, 6000), Some(0));
    assert_eq!(windows.update(address, 30, 7000), Some(37_000));
    assert_eq!(windows.update(address, u8::MAX, 8000), None);
    assert_eq!(windows.update(address, 30, 9000), Some(37_000));
    assert_eq!(windows.update(address, 1, u64::MAX - 500), Some(u64::MAX));
    assert_eq!(windows.update(address, 0, u64::MAX), Some(0));
}

#[test]
fn pairing_windows_are_isolated_by_address_and_radio() {
    let mut first_radio = PairingWindows::default();
    let mut second_radio = PairingWindows::default();
    assert_eq!(first_radio.update([1; 6], 30, 1000), Some(31_000));
    assert_eq!(first_radio.update([2; 6], 30, 2000), Some(32_000));
    assert_eq!(second_radio.update([1; 6], 30, 3000), Some(33_000));
    assert_eq!(first_radio.update([1; 6], 0, 4000), Some(0));
    assert_eq!(first_radio.update([2; 6], 30, 5000), Some(32_000));
    assert_eq!(second_radio.update([1; 6], 30, 6000), Some(33_000));
}

#[test]
fn pairing_status_and_scan_response_names_preserve_each_other() {
    let mut nearby = HashMap::new();
    let address = [1; 6];
    let marker = Profile::MarkerControlBoard;
    let accessory = cache_discovery(&mut nearby, address, marker, b"Odyssey Marker");
    assert_eq!(accessory.pairing_window_expires_at_ms, None);
    accessory.pairing_window_expires_at_ms = Some(31_000);
    let accessory = cache_discovery(&mut nearby, address, marker, b"");
    assert_eq!(accessory.name, "Odyssey Marker");
    assert_eq!(accessory.pairing_window_expires_at_ms, Some(31_000));
    let accessory = cache_discovery(&mut nearby, address, marker, b"Odyssey Marker renamed");
    assert_eq!(accessory.pairing_window_expires_at_ms, Some(31_000));
    accessory.pairing_window_expires_at_ms = Some(0);
    let accessory = cache_discovery(&mut nearby, address, marker, b"");
    assert_eq!(accessory.name, "Odyssey Marker renamed");
    assert_eq!(accessory.pairing_window_expires_at_ms, Some(0));
    let other = cache_discovery(&mut nearby, [2; 6], marker, b"");
    assert_eq!(other.pairing_window_expires_at_ms, None);
}
