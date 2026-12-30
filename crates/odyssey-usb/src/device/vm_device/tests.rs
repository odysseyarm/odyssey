use odyssey_protocol::v1::{
    Channel, ConfigId, Error as WireError, PairingError, PairingResult, Prop, PropId, Stream,
};
use odyssey_protocol::{ImuBatcher, List, Port, ReadRegisterResponse};

use super::test_peer::{Peer, hello, link};
use super::*;
use crate::device::transport::encode;
use crate::device::usb_bulk_io::BulkEndpoints;
use crate::device::usb_bulk_io::test_bus::{FakeOut, fake_in};

/// Opens a simulated link to a unit that answers with `hello`.
async fn open(interface_protocol: u8, hello: Hello) -> (Result<Session>, Peer) {
    let (connecting, mut peer) = Peer::behind(|outgoing, incoming| {
        let session = VmDevice::connect_simulated(interface_protocol, outgoing, incoming);
        tokio::spawn(session)
    });
    if interface_protocol == odyssey_protocol::USB_INTERFACE_PROTOCOL {
        let (id, body) = peer.request().await;
        assert!(
            matches!(body, Request::Hello(host) if host == HostHello::TO_TRACKER),
            "the first message is Hello"
        );
        assert_ne!(id, 0);
        peer.answer(id, Ok(Response::Hello(hello))).await;
    }
    (connecting.await.unwrap(), peer)
}

#[tokio::test]
async fn the_interface_protocol_decides_before_any_message_is_sent() {
    for protocol in 0..odyssey_protocol::USB_INTERFACE_PROTOCOL {
        let (below, mut peer) = open(protocol, hello(512)).await;
        assert!(matches!(below, Ok(Session::UpdateRequired)));
        assert!(
            peer.try_request().is_none(),
            "USB format {protocol} is below the floor"
        );
    }

    let newer = odyssey_protocol::USB_INTERFACE_PROTOCOL + 1;
    let (ahead, mut peer) = open(newer, hello(512)).await;
    assert!(matches!(ahead, Ok(Session::DesktopUpdateRequired)));
    assert!(peer.try_request().is_none());

    let (ready, _peer) = open(odyssey_protocol::USB_INTERFACE_PROTOCOL, hello(512)).await;
    let Ok(Session::Ready {
        device,
        hello: reported,
    }) = ready
    else {
        panic!("a unit of this generation connects");
    };
    assert_eq!(*reported, device.hello().clone());
    assert!(device.schema_mismatch().is_none());
}

#[tokio::test]
async fn a_hello_that_only_speaks_a_newer_minor_needs_a_desktop_update() {
    let mut newer = hello(512);
    newer.protocol[1] += 1;
    let (session, _peer) = open(odyssey_protocol::USB_INTERFACE_PROTOCOL, newer).await;
    assert!(matches!(session, Ok(Session::DesktopUpdateRequired)));
}

/// Trackers are updated over USB DFU, so an older one keeps no link, but says what it is.
#[tokio::test]
async fn an_older_unit_is_only_identified() {
    let mut older = hello(512);
    older.protocol = [0, 5, 0];
    older.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    let (session, _peer) = open(odyssey_protocol::USB_INTERFACE_PROTOCOL, older.clone()).await;
    let Ok(Session::DfuOnly { hello }) = session else {
        panic!("an older unit needs USB DFU");
    };
    assert_eq!(*hello, older);
}

#[tokio::test]
async fn an_update_frame_is_answered_with_the_state_of_the_update() {
    use odyssey_protocol::ota::{Code, QUERY_FRAME, Status};

    let mut hello = hello(512);
    hello.ota_revision = odyssey_protocol::OTA_PROTOCOL_REVISION;
    let (device, mut peer) =
        Peer::behind(|outgoing, incoming| VmDevice::from_hello_channels(hello, outgoing, incoming));
    let status = Status {
        error: Code::Ok,
        app_slot: 1,
        supported: 1,
        staged: 0,
        receiving: None,
        offset: 0,
    };
    let exchange = tokio::spawn(async move { device.ota_exchange(&QUERY_FRAME).await });
    let (id, body) = peer.request().await;
    assert!(matches!(body, Request::Ota(frame) if *frame == QUERY_FRAME));
    peer.answer(id, Ok(Response::Ota(status.encode()))).await;
    assert_eq!(
        Status::decode(&exchange.await.unwrap().unwrap()),
        Ok(status)
    );
}

#[tokio::test]
async fn responses_reach_the_request_with_their_id_in_any_order() {
    let (device, mut peer) = link();
    let uuid = tokio::spawn({
        let device = device.clone();
        async move { device.read_uuid().await }
    });
    let (first, body) = peer.request().await;
    assert!(matches!(body, Request::ReadProp(PropId::Uuid)));
    let bonds = tokio::spawn({
        let device = device.clone();
        async move { device.list_bonds().await }
    });
    let (second, body) = peer.request().await;
    assert!(matches!(body, Request::ListBonds));
    assert_ne!(first, second);
    peer.answer(second, Ok(Response::Bonds(List::default())))
        .await;
    peer.answer(first, Ok(Response::Prop(Prop::Uuid([9; 6]))))
        .await;
    assert_eq!(uuid.await.unwrap().unwrap(), [9; 6]);
    assert_eq!(bonds.await.unwrap().unwrap().len(), 0);
}

#[tokio::test]
async fn a_refusal_surfaces_as_the_device_error() {
    let (device, mut peer) = link();
    let reading = tokio::spawn({
        let device = device.clone();
        async move { device.read_netcore_version().await }
    });
    let (id, _) = peer.request().await;
    peer.answer(id, Err(WireError::Unsupported)).await;
    assert!(reading.await.unwrap().unwrap_err().is_unsupported());
}

#[tokio::test]
async fn a_register_reply_for_another_address_is_rejected() {
    let (device, mut peer) = link();
    let reading = tokio::spawn({
        let device = device.clone();
        async move { device.read_register(Port::Nf, 1, 2).await }
    });
    let (id, body) = peer.request().await;
    assert!(
        matches!(body, Request::ReadRegister(register) if (register.bank, register.address) == (1, 2))
    );
    peer.answer(
        id,
        Ok(Response::Register(ReadRegisterResponse {
            bank: 1,
            address: 3,
            data: 7,
        })),
    )
    .await;
    assert!(matches!(
        reading.await.unwrap(),
        Err(Error::UnexpectedReply(_))
    ));
}

#[tokio::test]
async fn a_message_beyond_the_peers_limit_is_never_sent() {
    let (outgoing, mut requests) = mpsc::channel(8);
    let (_replies, incoming) = mpsc::channel(8);
    let device = VmDevice::from_hello_channels(hello(8), outgoing, incoming);
    assert!(matches!(
        device.set_name("a name longer than eight bytes").await,
        Err(Error::MessageTooLarge(_))
    ));
    requests.try_recv().unwrap_err();
}

#[tokio::test]
async fn a_reply_under_a_different_or_unknown_endpoint_key_fails_its_request() {
    let (device, mut peer) = link();
    for key in [Request::ReadConfig(ConfigId::Accel).key(), [0; 4]] {
        let reading = tokio::spawn({
            let device = device.clone();
            async move { device.read_uuid().await }
        });
        let (id, request) = peer.request().await;
        assert!(matches!(request, Request::ReadProp(PropId::Uuid)));
        peer.send(&UnitMsg::Response {
            id,
            key,
            result: Ok(Response::Prop(Prop::Uuid([9; 6]))),
        })
        .await;
        assert!(matches!(
            reading.await.unwrap(),
            Err(Error::UnexpectedReply(_))
        ));
    }
}

#[tokio::test]
async fn an_unknown_message_is_skipped_and_the_next_one_still_arrives() {
    let (device, mut peer) = link();
    let reading = tokio::spawn({
        let device = device.clone();
        async move { device.read_uuid().await }
    });
    let (id, _) = peer.request().await;
    // An event under a topic key no build defines, then the answer, in one transfer.
    let mut transfer = vec![10, 0xc0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];
    transfer.extend(
        encode(
            &UnitMsg::Response {
                id,
                key: Request::ReadProp(PropId::Uuid).key(),
                result: Ok(Response::Prop(Prop::Uuid([4; 6]))),
            },
            512,
        )
        .unwrap(),
    );
    peer.send_transfer(Channel::Control, transfer).await;
    assert_eq!(reading.await.unwrap().unwrap(), [4; 6]);
}

#[tokio::test]
async fn pending_requests_fail_once_the_link_closes() {
    let (device, mut peer) = link();
    let reading = tokio::spawn({
        let device = device.clone();
        async move { device.read_uuid().await }
    });
    peer.request().await;
    drop(peer.replies);
    assert!(matches!(reading.await.unwrap(), Err(Error::Closed)));
    device.closed().await;
    assert!(matches!(device.read_uuid().await, Err(Error::Closed)));
}

#[tokio::test(start_paused = true)]
async fn any_failed_usb_endpoint_closes_the_link() {
    use std::io::ErrorKind;

    let gone = || (Vec::new(), Err(ErrorKind::ConnectionAborted));
    let fault = || (Vec::new(), Err(ErrorKind::Other));
    let cases = [
        ("the device is gone", vec![gone()], vec![gone()], None),
        (
            "the control endpoint faults",
            vec![fault(); 4],
            vec![],
            None,
        ),
        ("the data endpoint faults", vec![], vec![fault(); 4], None),
        ("a write fails", vec![], vec![], Some(ErrorKind::Other)),
    ];
    for (case, control_faults, data_faults, write_fault) in cases {
        let (control, control_in) = fake_in();
        let (data, data_in) = fake_in();
        let device = VmDevice::start(Transport::bulk(BulkEndpoints {
            control_in,
            data_in,
            out: FakeOut(write_fault),
        }));
        let request = tokio::spawn({
            let device = device.clone();
            async move { device.read_uuid().await }
        });
        for fault in control_faults {
            control.send(fault).unwrap();
        }
        for fault in data_faults {
            data.send(fault).unwrap();
        }
        assert_closed(&device, case).await;
        assert!(
            matches!(request.await.unwrap(), Err(Error::Closed)),
            "{case}"
        );
    }
}

/// A device whose link is closed resolves `closed` and refuses requests.
async fn assert_closed(device: &VmDevice, case: &str) {
    tokio::time::timeout(Duration::from_secs(1), device.closed())
        .await
        .unwrap_or_else(|_open| panic!("the link stays open when {case}"));
    assert!(
        matches!(device.read_uuid().await, Err(Error::Closed)),
        "{case}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_bluetooth_link_closes_when_one_of_its_channels_does() {
    use std::net::Shutdown;

    use crate::device::l2cap_transport::L2capLink;

    let open = || {
        let (link, unit) = L2capLink::pair().unwrap();
        (VmDevice::start(Transport::l2cap_link(link)), unit)
    };

    let (device, [control, _data]) = open();
    drop(control);
    assert_closed(&device, "the unit closes the control channel").await;

    let (device, [_control, data]) = open();
    drop(data);
    assert_closed(&device, "the unit closes the data channel").await;

    // The unit's side takes nothing more, but does not end its own sending.
    let (device, [control, _data]) = open();
    control.shutdown(Shutdown::Read).unwrap();
    assert!(matches!(device.read_uuid().await, Err(Error::Closed)));
    assert_closed(&device, "a write fails").await;
}

#[tokio::test(start_paused = true)]
async fn losing_the_dongle_closes_the_links_through_it() {
    let (mux, dongle) = crate::device::mux_device::test_dongle::dongle().await;
    let device = VmDevice::start(Transport::relay(mux, [8; 6]));
    drop(dongle);
    assert_closed(&device, "the dongle is gone").await;
}

#[tokio::test(start_paused = true)]
async fn report_streams_end_once_the_link_closes() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_imu().await }
    });
    let (id, _) = peer.request().await;
    peer.ok(id).await;
    let mut imu = Box::pin(opening.await.unwrap().unwrap());
    drop(peer.replies);
    let ended = tokio::time::timeout(Duration::from_secs(1), imu.next()).await;
    assert!(matches!(ended, Ok(None)), "{ended:?}");
    assert!(matches!(device.stream_imu().await, Err(Error::Closed)));
}

#[tokio::test(start_paused = true)]
async fn a_reader_that_stalls_loses_the_oldest_reports_and_goes_on_in_order() {
    const LOST: u32 = 50;
    const BUFFER: u32 = streams::STREAM_BUFFER as u32;

    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_impact().await }
    });
    let (id, _) = peer.request().await;
    peer.ok(id).await;
    let mut impacts = Box::pin(opening.await.unwrap().unwrap());
    let send = async |timestamps| {
        for timestamp in timestamps {
            let impact = ImpactReport { timestamp };
            peer.send(&UnitMsg::ImpactReport(impact)).await;
        }
        // Time only goes on once the link has handed over everything.
        tokio::time::sleep(Duration::from_millis(1)).await;
    };
    send(0..LOST + BUFFER).await;
    for timestamp in LOST..LOST + BUFFER {
        assert_eq!(impacts.next().await.unwrap().timestamp, timestamp);
    }
    send(1000..1002).await;
    drop(peer);
    for timestamp in 1000..1002 {
        assert_eq!(impacts.next().await.unwrap().timestamp, timestamp);
    }
    assert!(impacts.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn clear_all_streams_resends_until_the_unit_acknowledges() {
    let (device, mut peer) = link();
    let clearing = tokio::spawn({
        let device = device.clone();
        async move { device.clear_all_streams().await }
    });
    let (_, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update) if update.action == StreamAction::DisableAll
    ));
    // The first message after a reboot is sometimes lost: no answer to the first attempt.
    let (id, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update) if update.action == StreamAction::DisableAll
    ));
    peer.ok(id).await;
    clearing.await.unwrap().unwrap();
}

#[tokio::test]
async fn every_measurement_reaches_the_subscriber_in_order() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_imu().await }
    });
    let (id, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update)
            if update.stream == Stream::Imu && update.action == StreamAction::Enable
    ));
    peer.ok(id).await;
    let mut imu = Box::pin(opening.await.unwrap().unwrap());
    let mean = UnitMsg::ImuReport(ImuReport {
        timestamp: 10_000,
        duration_us: 10_000,
        ..ImuReport::default()
    });
    let mut batcher = ImuBatcher::default();
    for ms in 10..=12 {
        batcher.push(ms * 1_000, [0.0; 3].into(), [0.0; 3].into());
    }
    let batch = batcher.take().expect("two samples");
    let mut transfer = encode(&mean, 512).unwrap();
    transfer.extend(encode(&UnitMsg::ImuBatch(batch), 512).unwrap());
    peer.send_transfer(Channel::Data, transfer).await;
    for expected in [(10_000, 10_000), (11_000, 1_000), (12_000, 1_000)] {
        let report = imu.next().await.unwrap();
        assert_eq!((report.timestamp, report.duration_us), expected);
    }
    assert!(matches!(
        device.stream_imu().await,
        Err(Error::StreamOpen(StreamKind::Imu))
    ));
}

#[tokio::test]
async fn the_reports_of_a_transfer_stay_together() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move {
            let battery = device.stream_battery().await.unwrap();
            let kinds = [
                StreamKind::Markers,
                StreamKind::Imu,
                StreamKind::Battery,
                StreamKind::Imu,
            ];
            let (reports, failed) = device.stream_reports(&kinds).await;
            assert!(
                matches!(
                    failed[..],
                    [
                        (StreamKind::Battery, Error::StreamOpen(StreamKind::Battery)),
                        (StreamKind::Imu, Error::StreamOpen(StreamKind::Imu)),
                    ]
                ),
                "{failed:?}"
            );
            (Box::pin(reports), Box::pin(battery))
        }
    });
    for stream in [Stream::Battery, Stream::Markers, Stream::Imu] {
        let (id, body) = peer.request().await;
        assert!(matches!(
            body,
            Request::StreamUpdate(update)
                if update.stream == stream && update.action == StreamAction::Enable
        ));
        peer.ok(id).await;
    }
    let motion = |timestamp| {
        UnitMsg::ImuReport(ImuReport {
            timestamp,
            ..ImuReport::default()
        })
    };
    let frame = |timestamp| {
        UnitMsg::from(MarkersReport {
            timestamp,
            points: [nalgebra::Point2::new(0, 0); 16],
        })
    };
    let battery = UnitMsg::BatteryReport(BatteryReport {
        percent: 45,
        charging: false,
    });
    for transfer in [
        vec![motion(5), battery, frame(1), motion(10), frame(6)],
        vec![motion(15)],
    ] {
        let bytes = transfer.iter().flat_map(|m| encode(m, 512).unwrap());
        peer.send_transfer(Channel::Data, bytes.collect()).await;
    }
    let (mut reports, mut battery) = opening.await.unwrap();
    assert_eq!(battery.next().await.unwrap().percent, 45);
    for expected in [
        vec![("motion", 5), ("frame", 1), ("motion", 10), ("frame", 6)],
        vec![("motion", 15)],
    ] {
        let transfer = reports.next().await.unwrap();
        let got: Vec<_> = transfer
            .iter()
            .map(|report| match report {
                Report::Motion(MotionReport::Mean(report)) => ("motion", report.timestamp),
                Report::Markers(MarkerReport::Current(report)) => ("frame", report.timestamp),
                other => panic!("not subscribed: {other:?}"),
            })
            .collect();
        assert_eq!(got, expected);
    }
    drop(reports);
    for stream in [Stream::Markers, Stream::Imu] {
        let (_, body) = peer.request().await;
        assert!(matches!(
            body,
            Request::StreamUpdate(update)
                if update.stream == stream && update.action == StreamAction::Disable
        ));
    }
}

#[tokio::test]
async fn sparse_marker_reports_arrive_as_dense_reports() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_markers().await }
    });
    let (id, _) = peer.request().await;
    peer.ok(id).await;
    let mut markers = Box::pin(opening.await.unwrap().unwrap());
    let mut dense = MarkersReport {
        timestamp: 0,
        points: [nalgebra::Point2::new(0, 0); 16],
    };
    dense.points[0] = nalgebra::Point2::new(10, 20);
    peer.send(&UnitMsg::from(dense)).await;
    assert_eq!(markers.next().await.unwrap(), dense);
}

#[tokio::test]
async fn battery_reports_are_enabled_like_every_other_stream() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_battery().await }
    });
    let (id, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update)
            if update.stream == Stream::Battery && update.action == StreamAction::Enable
    ));
    peer.ok(id).await;
    let mut battery = Box::pin(opening.await.unwrap().unwrap());
    let report = BatteryReport {
        percent: 45,
        charging: false,
    };
    peer.send(&UnitMsg::BatteryReport(report)).await;
    assert_eq!(battery.next().await.unwrap().percent, 45);
}

#[tokio::test]
async fn dropping_a_stream_tells_the_unit_to_stop_before_a_replacement_enables() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_impact().await }
    });
    let (id, _) = peer.request().await;
    peer.ok(id).await;
    let stream = opening.await.unwrap().unwrap();
    drop(stream);
    let (_, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update)
            if update.stream == Stream::Impact && update.action == StreamAction::Disable
    ));
    let replacement = tokio::spawn({
        let device = device.clone();
        async move { device.stream_impact().await.map(drop) }
    });
    let (id, body) = peer.request().await;
    assert!(matches!(
        body,
        Request::StreamUpdate(update) if update.action == StreamAction::Enable
    ));
    peer.ok(id).await;
    replacement.await.unwrap().unwrap();
}

#[tokio::test]
async fn forgotten_streams_send_no_disable() {
    let (device, mut peer) = link();
    let opening = tokio::spawn({
        let device = device.clone();
        async move { device.stream_imu().await }
    });
    let (id, _) = peer.request().await;
    peer.ok(id).await;
    let stream = opening.await.unwrap().unwrap();
    device.forget_streams();
    drop(stream);
    tokio::task::yield_now().await;
    assert!(peer.try_request().is_none());
}

#[tokio::test(start_paused = true)]
async fn requests_time_out_when_the_unit_stops_reading() {
    let (device, _peer) = link();
    // One more than the queue to the unit holds.
    for _ in 0..=64 {
        let answer = tokio::time::timeout(2 * REQUEST_TIMEOUT, device.request(Request::ListBonds))
            .await
            .expect("the request ends on its own");
        assert!(matches!(answer, Err(Error::Timeout(REQUEST_TIMEOUT))));
    }
    let sending = device.core.send_detached(Request::ListBonds);
    let sent = tokio::time::timeout(2 * REQUEST_TIMEOUT, sending).await;
    assert!(matches!(sent, Ok(Err(Error::Timeout(REQUEST_TIMEOUT)))));
}

#[tokio::test(start_paused = true)]
async fn slow_answers_to_pairing_and_bond_requests_are_awaited() {
    let (device, mut peer) = link();
    let requests = tokio::spawn(async move {
        device.start_pairing(1000).await?;
        device.clear_bond().await
    });
    for _ in 0..2 {
        let (id, _) = peer.request().await;
        // Longer than the 2 s that the unit gives its radio to start advertising.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        peer.ok(id).await;
    }
    requests.await.unwrap().unwrap();
}

/// Starts pairing, which the unit must hear about and acknowledges.
async fn start_pairing(device: &VmDevice, peer: &mut Peer) {
    let starting = tokio::spawn({
        let device = device.clone();
        async move { device.start_pairing(1000).await }
    });
    let (id, body) = tokio::time::timeout(Duration::from_secs(1), peer.request())
        .await
        .expect("the request reaches the unit at once");
    assert!(matches!(body, Request::StartPairing(start) if start.timeout_ms == 1000));
    peer.ok(id).await;
    starting.await.unwrap().unwrap();
}

#[tokio::test]
async fn pairing_results_wait_for_their_reader_and_failures_are_typed() {
    let (device, mut peer) = link();
    start_pairing(&device, &mut peer).await;
    peer.send(&UnitMsg::PairingResult(PairingResult {
        result: Err(PairingError::BondsFull),
    }))
    .await;
    assert!(matches!(
        device.wait_pairing_event().await,
        Err(Error::Pairing(PairingError::BondsFull))
    ));
}

#[tokio::test(start_paused = true)]
async fn pairing_can_start_again_while_someone_waits_for_the_last_attempt() {
    let (device, mut peer) = link();
    start_pairing(&device, &mut peer).await;
    let first = tokio::spawn({
        let device = device.clone();
        async move { device.wait_pairing_event().await }
    });
    tokio::task::yield_now().await;
    start_pairing(&device, &mut peer).await;
    assert!(matches!(first.await.unwrap(), Err(Error::PairingReplaced)));
}

#[tokio::test(start_paused = true)]
async fn an_attempt_goes_on_when_the_caller_gives_up_on_a_restart() {
    let (device, mut peer) = link();
    start_pairing(&device, &mut peer).await;
    let first = tokio::spawn({
        let device = device.clone();
        async move { device.wait_pairing_event().await }
    });
    tokio::task::yield_now().await;
    let given_up =
        tokio::time::timeout(Duration::from_millis(10), device.start_pairing(1000)).await;
    given_up.unwrap_err();
    peer.send(&UnitMsg::PairingResult(PairingResult {
        result: Err(PairingError::BondsFull),
    }))
    .await;
    assert!(matches!(
        first.await.unwrap(),
        Err(Error::Pairing(PairingError::BondsFull))
    ));
}

/// Opens a radio link to a unit that has not answered `Hello` yet.
fn open_over_radio() -> (tokio::task::JoinHandle<Result<Session>>, Peer) {
    Peer::behind(|outgoing, incoming| {
        let mut transport = Transport::from_channels(outgoing, incoming);
        transport.kind = LinkKind::Relayed;
        tokio::spawn(VmDevice::open(transport))
    })
}

#[tokio::test(start_paused = true)]
async fn a_radio_unit_without_a_hello_answer_must_update_over_usb() {
    let (opening, _peer) = open_over_radio();
    assert!(matches!(opening.await.unwrap(), Err(Error::ConnectOverUsb)));
}

#[tokio::test(start_paused = true)]
async fn a_radio_unit_is_ready_even_if_its_first_hello_is_lost() {
    let (opening, mut peer) = open_over_radio();
    peer.request().await;
    let (id, body) = peer.request().await;
    assert!(matches!(body, Request::Hello(_)));
    peer.answer(id, Ok(Response::Hello(hello(512)))).await;
    assert!(matches!(opening.await.unwrap(), Ok(Session::Ready { .. })));
}

#[tokio::test(start_paused = true)]
async fn a_radio_link_lost_during_the_hello_does_not_count_as_old_firmware() {
    let (opening, mut peer) = open_over_radio();
    peer.request().await;
    drop(peer);
    assert!(matches!(opening.await.unwrap(), Err(Error::Closed)));
}

#[tokio::test]
async fn dfu_object_transfer_checks_packet_receipts_and_final_checksum() {
    use odyssey_protocol::ota::nrf_dfu;

    for bad_receipt in [false, true] {
        let (device, mut peer) = link();
        let bytes = vec![0x5a; 8 * odyssey_protocol::v1::MAX_OTA_DATA];
        let crc = odyssey_protocol::ota::crc32(&bytes);
        let transfer_bytes = bytes.clone();
        let transfer =
            tokio::spawn(async move { device.write_nrf_dfu_object(0, &transfer_bytes, crc).await });

        let (id, request) = peer.request().await;
        assert!(
            matches!(&request, Request::NrfDfu(payload) if payload.0 == [nrf_dfu::CONTROL, nrf_dfu::SET_PRN, 8, 0])
        );
        peer.answer(
            id,
            Ok(Response::NrfDfu(nrf_dfu::response(
                nrf_dfu::SET_PRN,
                nrf_dfu::SUCCESS,
            ))),
        )
        .await;
        let (id, request) = peer.request().await;
        assert!(
            matches!(&request, Request::NrfDfu(payload) if payload.0 == [nrf_dfu::CONTROL, nrf_dfu::SELECT, nrf_dfu::DATA])
        );
        peer.answer(id, Ok(Response::NrfDfu(nrf_dfu::selected(0, 0))))
            .await;
        let (id, request) = peer.request().await;
        assert!(
            matches!(&request, Request::NrfDfu(payload) if payload.0 == [nrf_dfu::CONTROL, nrf_dfu::CREATE, nrf_dfu::DATA, 0xe0, 0x06, 0, 0])
        );
        peer.answer(
            id,
            Ok(Response::NrfDfu(nrf_dfu::response(
                nrf_dfu::CREATE,
                nrf_dfu::SUCCESS,
            ))),
        )
        .await;

        for packet_index in 0..8 {
            let (id, request) = peer.request().await;
            assert_ne!(id, 0);
            assert!(
                matches!(&request, Request::NrfDfu(payload) if payload.0.len() == odyssey_protocol::v1::MAX_OTA_DATA + 1 && payload.0[0] == nrf_dfu::PACKET && payload.0[1..] == bytes[packet_index * odyssey_protocol::v1::MAX_OTA_DATA..(packet_index + 1) * odyssey_protocol::v1::MAX_OTA_DATA])
            );
            if packet_index == 7 {
                let receipt_crc = if bad_receipt { crc ^ 1 } else { crc };
                peer.answer(
                    id,
                    Ok(Response::NrfDfu(nrf_dfu::checksum(
                        bytes.len() as u32,
                        receipt_crc,
                    ))),
                )
                .await;
            }
        }

        if bad_receipt {
            assert!(matches!(
                transfer.await.unwrap(),
                Err(Error::UnexpectedReply(_))
            ));
            continue;
        }

        let (id, request) = peer.request().await;
        assert!(
            matches!(&request, Request::NrfDfu(payload) if payload.0 == [nrf_dfu::CONTROL, nrf_dfu::CHECKSUM[0]])
        );
        peer.answer(
            id,
            Ok(Response::NrfDfu(nrf_dfu::checksum(bytes.len() as u32, crc))),
        )
        .await;
        let (id, request) = peer.request().await;
        assert!(
            matches!(&request, Request::NrfDfu(payload) if payload.0 == [nrf_dfu::CONTROL, nrf_dfu::EXECUTE[0]])
        );
        peer.answer(
            id,
            Ok(Response::NrfDfu(nrf_dfu::response(
                nrf_dfu::EXECUTE[0],
                nrf_dfu::SUCCESS,
            ))),
        )
        .await;
        transfer.await.unwrap().unwrap();
    }
}

/// Hints that queued up on a slow link would arrive when the markers are somewhere else.
#[tokio::test(start_paused = true)]
async fn a_marker_hint_waits_for_the_answer_to_the_last_one() {
    let (device, mut peer) = link();
    let send = || device.send_marker_hint(MarkerHint::new(&[[1, 2]; 4], 7));
    send().unwrap();
    assert!(matches!(send(), Err(Error::Busy)));
    let (id, _) = peer.request().await;
    assert!(peer.try_request().is_none(), "the second one was dropped");
    peer.ok(id).await;
    // The answer goes through the link's task.
    tokio::time::sleep(Duration::from_millis(1)).await;
    send().unwrap();
    assert!(matches!(send(), Err(Error::Busy)));
    // A lost answer holds up the hints only for a while.
    tokio::time::sleep(REQUEST_TIMEOUT).await;
    send().unwrap();
    drop(peer);
    tokio::time::sleep(REQUEST_TIMEOUT).await;
    assert!(matches!(send(), Err(Error::Closed)));
}
