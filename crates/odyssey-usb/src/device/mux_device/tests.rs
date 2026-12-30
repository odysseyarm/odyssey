use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::rpc::HELLO_KEY;
use odyssey_protocol::v1::{
    HostMsg, PairingResult as WirePairingResult, Request as TrackerRequest,
};

use super::test_dongle::{answering, dongle, dongle_hello};
use super::*;
use crate::device::vm_device::VmDevice;
use crate::device::vm_device::test_peer::hello as unit_hello;

#[tokio::test]
async fn the_interface_protocol_decides_before_any_message_is_sent() {
    let current = odyssey_protocol::USB_INTERFACE_PROTOCOL;
    for protocol in (0..current).chain([current + 1]) {
        let (outgoing, mut requests) = mpsc::channel(8);
        let (_replies, incoming) = mpsc::channel(8);
        let session = MuxDevice::connect_simulated(protocol, outgoing, incoming)
            .await
            .unwrap();
        assert!(
            if protocol < current {
                matches!(session, Session::UpdateRequired)
            } else {
                matches!(session, Session::DesktopUpdateRequired)
            },
            "{session:?}"
        );
        requests.try_recv().unwrap_err();
    }
}

#[tokio::test]
async fn an_older_dongle_allows_discovery_and_marker_ota_but_blocks_normal_control() {
    let mut older = dongle_hello();
    older.protocol = [0, 5, 0];
    older.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    let (Ok(Session::UpdateOnly { device, .. }), mut dongle) = answering(older).await else {
        panic!("dongle exposes OTA-only relay session");
    };

    let listing = tokio::spawn({
        let device = device.clone();
        async move { device.request_devices().await }
    });
    let (id, body) = dongle.request().await;
    assert!(matches!(body, DongleRequest::ListDevices));
    dongle
        .answer(id, Ok(DongleResponse::Devices(List::default())))
        .await;
    assert!(listing.await.unwrap().unwrap().is_empty());
    let subscribing = tokio::spawn({
        let device = device.clone();
        async move { device.subscribe_device_list().await }
    });
    let (id, body) = dongle.request().await;
    assert!(matches!(body, DongleRequest::SubscribeDevices));
    dongle.ok(id).await;
    subscribing.await.unwrap().unwrap();
    let mut changed = List::default();
    changed.0.push([9; 6]).unwrap();
    dongle.send(&DongleToHost::DevicesChanged(changed)).await;
    assert_eq!(
        device.receive_snapshot().await.unwrap().as_slice(),
        &[[9; 6]]
    );
    let marker_ota = tokio::spawn({
        let mut frame = List::default();
        frame.0.push(0).unwrap();
        let device = device.clone();
        async move {
            device
                .marker_ota_exchange(MarkerOtaExchange {
                    address: [7; 6],
                    frame,
                })
                .await
        }
    });
    let (id, body) = tokio::time::timeout(Duration::from_secs(1), dongle.request())
        .await
        .expect("update-only link sends marker OTA");
    assert!(matches!(body, DongleRequest::MarkerOta(request)
        if request.address == [7; 6] && request.frame[..] == [0]));
    let reply = MarkerOtaReply {
        status: Some([0x42; odyssey_protocol::ota::STATUS_LEN]),
        max_frame: 20,
        firmware_version: "0.1.4-nightly.20261210.t103752.gf6829a8826cc"
            .parse()
            .expect("fits"),
    };
    dongle
        .answer(id, Ok(DongleResponse::MarkerOta(reply.clone())))
        .await;
    assert_eq!(marker_ota.await.unwrap().unwrap(), reply);
    assert!(matches!(
        device.start_pairing(100).await,
        Err(Error::UpdateRequired)
    ));
    assert!(dongle.try_request().is_none());
}

#[tokio::test]
async fn a_dongle_that_only_speaks_a_newer_minor_needs_a_desktop_update() {
    let mut newer = dongle_hello();
    newer.protocol[1] += 1;
    let (session, _dongle) = answering(newer).await;
    assert!(matches!(session, Ok(Session::DesktopUpdateRequired)));
}

#[tokio::test]
async fn a_dongle_lists_its_marker_boards_unless_its_firmware_is_older() {
    use odyssey_protocol::v1::Error as WireError;

    let (device, mut dongle) = dongle().await;
    let boards = [[1; 6], [2; 6]];
    let mut listed = List::default();
    listed.0.extend_from_slice(&boards).unwrap();
    for (answer, expected) in [
        (
            Ok(DongleResponse::AccessoryBonds(listed)),
            Some(boards.to_vec()),
        ),
        (Err(WireError::Unsupported), None),
    ] {
        let listing = tokio::spawn({
            let device = device.clone();
            async move { device.list_accessory_bonds().await }
        });
        let (id, body) = dongle.request().await;
        assert!(matches!(body, DongleRequest::ListAccessoryBonds));
        dongle.answer(id, answer).await;
        assert_eq!(listing.await.unwrap().unwrap(), expected);
    }

    let removing = tokio::spawn(async move { device.remove_accessory_bond([2; 6]).await });
    let (id, body) = dongle.request().await;
    assert!(matches!(
        body,
        DongleRequest::RemoveAccessoryBond([2, 2, 2, 2, 2, 2])
    ));
    dongle.ok(id).await;
    removing.await.unwrap().unwrap();
}

#[tokio::test]
async fn the_device_list_is_a_request_and_changes_arrive_as_events() {
    let (device, mut dongle) = dongle().await;
    let listing = tokio::spawn({
        let device = device.clone();
        async move { device.request_devices().await }
    });
    let (id, body) = dongle.request().await;
    assert!(matches!(body, DongleRequest::ListDevices));
    let mut units = List::default();
    units.0.push([1; 6]).unwrap();
    dongle.answer(id, Ok(DongleResponse::Devices(units))).await;
    assert_eq!(listing.await.unwrap().unwrap().as_slice(), &[[1; 6]]);

    let mut changed = List::default();
    changed.0.push([2; 6]).unwrap();
    dongle.send(&DongleToHost::DevicesChanged(changed)).await;
    assert_eq!(
        device.receive_snapshot().await.unwrap().as_slice(),
        &[[2; 6]]
    );
}

#[tokio::test(start_paused = true)]
async fn requests_time_out_when_the_dongle_stops_reading() {
    let (device, _dongle) = dongle().await;
    // One more than the queue to the dongle holds.
    for _ in 0..=64 {
        let answer = tokio::time::timeout(2 * QUICK_REQUEST_TIMEOUT, device.list_bonds())
            .await
            .expect("the request ends on its own");
        assert!(matches!(answer, Err(Error::Timeout(QUICK_REQUEST_TIMEOUT))));
    }
}

/// Starts pairing, which the dongle must hear about and acknowledges.
async fn start_pairing(device: &MuxDevice, dongle: &mut test_dongle::Dongle) {
    let starting = tokio::spawn({
        let device = device.clone();
        async move { device.start_pairing(500).await }
    });
    let (id, body) = tokio::time::timeout(Duration::from_secs(1), dongle.request())
        .await
        .expect("the request reaches the dongle at once");
    assert!(matches!(body, DongleRequest::StartPairing(start) if start.timeout_ms == 500));
    dongle.ok(id).await;
    starting.await.unwrap().unwrap();
}

fn wait_for_pairing(device: &MuxDevice) -> tokio::task::JoinHandle<Result<PairingEvent>> {
    let device = device.clone();
    tokio::spawn(async move { device.wait_pairing_event().await })
}

fn bonded_unit() -> BondedDevice {
    BondedDevice {
        addr: [3; 6],
        name: DeviceName::from_str_lossy("unit"),
    }
}

async fn report_pairing(
    dongle: &test_dongle::Dongle,
    result: std::result::Result<BondedDevice, PairingError>,
) {
    dongle
        .send(&DongleToHost::PairingResult(WirePairingResult { result }))
        .await;
}

#[tokio::test]
async fn a_pairing_result_waits_for_its_reader_and_names_the_failure() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    report_pairing(&dongle, Ok(bonded_unit())).await;
    assert!(
        matches!(device.wait_pairing_event().await, Ok(PairingEvent::Result(found)) if found == bonded_unit())
    );
    start_pairing(&device, &mut dongle).await;
    report_pairing(&dongle, Err(PairingError::Timeout)).await;
    assert!(matches!(
        device.wait_pairing_event().await,
        Ok(PairingEvent::Failed(PairingError::Timeout))
    ));
}

#[tokio::test(start_paused = true)]
async fn pairing_can_start_again_while_someone_waits_for_the_last_attempt() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let first = wait_for_pairing(&device);
    tokio::task::yield_now().await;
    start_pairing(&device, &mut dongle).await;
    assert!(matches!(first.await.unwrap(), Err(Error::PairingReplaced)));
    let second = wait_for_pairing(&device);
    report_pairing(&dongle, Ok(bonded_unit())).await;
    assert!(
        matches!(second.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
    );
}

#[tokio::test(start_paused = true)]
async fn an_attempt_goes_on_when_the_dongle_refuses_to_start_again() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let first = wait_for_pairing(&device);
    let restarting = tokio::spawn({
        let device = device.clone();
        async move { device.start_pairing(500).await }
    });
    let (id, _) = dongle.request().await;
    dongle
        .answer(id, Err(odyssey_protocol::v1::Error::Failed))
        .await;
    assert!(restarting.await.unwrap().is_err());
    report_pairing(&dongle, Ok(bonded_unit())).await;
    assert!(
        matches!(first.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
    );
}

#[tokio::test(start_paused = true)]
async fn a_report_reaches_the_first_waiter_when_the_answer_to_a_restart_is_lost() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let first = wait_for_pairing(&device);
    let restarting = tokio::spawn({
        let device = device.clone();
        async move { device.start_pairing(500).await }
    });
    dongle.request().await;
    report_pairing(&dongle, Ok(bonded_unit())).await;
    assert!(matches!(restarting.await.unwrap(), Err(Error::Timeout(_))));
    assert!(
        matches!(first.await.unwrap(), Ok(PairingEvent::Result(found)) if found == bonded_unit())
    );
}

#[tokio::test(start_paused = true)]
async fn a_cancel_ends_the_attempt_even_if_the_dongle_reports_nothing() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let waiting = wait_for_pairing(&device);
    let cancelling = tokio::spawn({
        let device = device.clone();
        async move { device.cancel_pairing().await }
    });
    let (id, body) = dongle.request().await;
    assert!(matches!(body, DongleRequest::CancelPairing));
    dongle.ok(id).await;
    cancelling.await.unwrap().unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(1), waiting).await;
    assert!(
        matches!(
            ended,
            Ok(Ok(Ok(PairingEvent::Failed(PairingError::Cancelled))))
        ),
        "{ended:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_late_cancel_report_does_not_end_the_next_attempt() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let restarting = tokio::spawn({
        let device = device.clone();
        async move {
            device.cancel_pairing().await?;
            device.start_pairing(500).await
        }
    });
    let (id, _) = dongle.request().await;
    dongle.ok(id).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    report_pairing(&dongle, Err(PairingError::Cancelled)).await;
    let (id, body) = dongle.request().await;
    assert!(matches!(body, DongleRequest::StartPairing(_)));
    dongle.ok(id).await;
    restarting.await.unwrap().unwrap();
    report_pairing(&dongle, Ok(bonded_unit())).await;
    assert!(matches!(
        device.wait_pairing_event().await,
        Ok(PairingEvent::Result(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn the_pairing_wait_covers_a_tracker_found_at_the_last_moment() {
    const TIMEOUT_MS: u32 = 300_000;
    let (device, mut dongle) = dongle().await;
    let starting = tokio::spawn({
        let device = device.clone();
        async move { device.start_pairing(TIMEOUT_MS).await }
    });
    let (id, _) = dongle.request().await;
    dongle.ok(id).await;
    starting.await.unwrap().unwrap();

    let waiting = wait_for_pairing(&device);
    let bonding = Duration::from_secs(20);
    tokio::time::sleep(Duration::from_millis(TIMEOUT_MS.into()) + bonding).await;
    assert!(!waiting.is_finished(), "the tracker can still bond");
    let ended = tokio::time::timeout(Duration::from_secs(15), waiting).await;
    assert!(matches!(ended, Ok(Ok(Err(Error::Timeout(_))))), "{ended:?}");
}

#[tokio::test(start_paused = true)]
async fn losing_the_dongle_ends_the_pairing_wait() {
    let (device, mut dongle) = dongle().await;
    start_pairing(&device, &mut dongle).await;
    let waiting = wait_for_pairing(&device);
    tokio::task::yield_now().await;
    drop(dongle);
    let ended = tokio::time::timeout(Duration::from_secs(1), waiting).await;
    assert!(matches!(ended, Ok(Ok(Err(Error::Closed)))), "{ended:?}");
}

#[tokio::test]
async fn a_unit_behind_the_dongle_is_reached_through_relay_frames() {
    let (device, mut dongle) = dongle().await;
    let unit = [7; 6];
    let opening = tokio::spawn({
        let device = device.clone();
        async move { VmDevice::open_via_mux(device, unit).await }
    });
    let HostToDongle::Relay {
        unit: relayed,
        channel,
        bytes,
    } = dongle.message().await
    else {
        panic!("expected a relayed transfer");
    };
    assert_eq!((relayed, channel), (unit, Channel::Control));
    // The relayed bytes are a transfer of the unit's own protocol.
    let Some(Item::Message(HostMsg::Request {
        id,
        body: odyssey_protocol::v1::Request::Hello(_),
    })) = Reader::<HostMsg>::new(Channel::Control, &bytes).next()
    else {
        panic!("the first relayed message is Hello");
    };
    let answer = encode(
        &odyssey_protocol::v1::UnitMsg::Response {
            id,
            key: HELLO_KEY,
            result: Ok(odyssey_protocol::v1::Response::Hello(unit_hello(251))),
        },
        251,
    )
    .unwrap();
    dongle
        .send(&DongleToHost::Relay {
            unit,
            channel: Channel::Control,
            bytes: List(heapless::Vec::from_slice(&answer).unwrap()),
        })
        .await;
    let Ok(Session::Ready {
        device: unit_device,
        ..
    }) = opening.await.unwrap()
    else {
        panic!("the unit answers through the relay");
    };
    assert_eq!(unit_device.hello().max_message, 251);
}

/// Opens the unit behind `dongle`, which answers with `hello`.
async fn open_through(
    device: &MuxDevice,
    dongle: &mut test_dongle::Dongle,
    hello: Hello,
) -> Session {
    let unit = [8; 6];
    let opening = tokio::spawn(VmDevice::open_via_mux(device.clone(), unit));
    let HostToDongle::Relay { bytes, .. } = dongle.message().await else {
        panic!("expected a relayed Hello");
    };
    let Some(Item::Message(HostMsg::Request {
        id,
        body: TrackerRequest::Hello(_),
    })) = Reader::<HostMsg>::new(Channel::Control, &bytes).next()
    else {
        panic!("expected a relayed Hello");
    };
    let answer = encode(
        &odyssey_protocol::v1::UnitMsg::Response {
            id,
            key: HELLO_KEY,
            result: Ok(odyssey_protocol::v1::Response::Hello(hello)),
        },
        251,
    )
    .unwrap();
    dongle
        .send(&DongleToHost::Relay {
            unit,
            channel: Channel::Control,
            bytes: List(heapless::Vec::from_slice(&answer).unwrap()),
        })
        .await;
    opening.await.unwrap().unwrap()
}

/// The one that is too old needs the update, and that is not always the unit.
#[tokio::test]
async fn a_unit_and_its_dongle_are_judged_apart() {
    let current = unit_hello(251).protocol;
    let older = [0, 5, 0];
    let newer = [current[0], current[1] + 1, 0];
    let mut older_dongle = dongle_hello();
    older_dongle.protocol = older;
    older_dongle.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    for (dongle_hello, unit, expected) in [
        (dongle_hello(), current, "ready"),
        (dongle_hello(), older, "update the unit"),
        (dongle_hello(), newer, "update Desktop"),
        (older_dongle.clone(), current, "update the dongle"),
        (older_dongle.clone(), older, "update the unit"),
        (older_dongle, newer, "update Desktop"),
    ] {
        let (session, mut dongle) = answering(dongle_hello.clone()).await;
        let (Session::Ready { device, .. } | Session::UpdateOnly { device, .. }) = session.unwrap()
        else {
            panic!("the dongle relays");
        };
        let mut hello = unit_hello(251);
        hello.protocol = unit;
        let (outcome, found) = match open_through(&device, &mut dongle, hello.clone()).await {
            Session::Ready { hello, .. } => ("ready", Some(hello)),
            Session::DfuOnly { hello } => ("update the unit", Some(hello)),
            Session::DongleUpdateRequired { hello } => ("update the dongle", Some(hello)),
            Session::DesktopUpdateRequired => ("update Desktop", None),
            other => panic!("unexpected outcome {other:?}"),
        };
        assert_eq!(outcome, expected, "{:?} {unit:?}", dongle_hello.protocol);
        assert!(found.is_none_or(|found| *found == hello));
        assert!(dongle.try_request().is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn a_unit_that_never_answers_through_the_relay_must_update_over_usb() {
    let (device, mut dongle) = dongle().await;
    let opening = tokio::spawn(VmDevice::open_via_mux(device, [8; 6]));
    dongle.message().await;
    assert!(matches!(opening.await.unwrap(), Err(Error::ConnectOverUsb)));
}
