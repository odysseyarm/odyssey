use odyssey_hub_common::accessory::AccessoryProblem;

use super::*;

fn server() -> HubServer {
    HubServer {
        device_list: DeviceList::default(),
        event_sender: broadcast::channel(1).0,
        marker_demand: crate::accessories::MarkerDemand::default(),
        device_list_change_sender: watch::Sender::default(),
        screen_calibrations: ScreenCalibrations::default(),
        screen_groups: ScreenGroupStore::default(),
        shot_delays: ShotDelays::default(),
        accessories: AccessoryStore::default(),
        accessory_connections: watch::Sender::default(),
        accessory_radios: crate::accessories::AccessoryRadios::new().0,
        dongle_list: DongleList::default(),
        dongle_list_change_sender: watch::Sender::default(),
        app_message_sender: mpsc::unbounded_channel().0,
    }
}
#[tokio::test]
async fn radio_rpc_stream_preserves_unknown_capacity_fixed_route_errors_and_clone_connection() {
    use common::accessory::{
        AccessoryConnectionInfo, AccessoryConnectionState, AccessoryRadio, AccessoryRadioInfo,
    };
    use odyssey_hub_server_interface::internal_client::InternalClient;
    use odyssey_hub_server_interface::internal_server::InternalServer;
    use odyssey_hub_server_interface::service_server::ServiceServer;
    use odyssey_hub_server_interface::{EmptyRequest, EnrollAccessoryRequest};
    use tokio_stream::wrappers::TcpListenerStream;
    use tokio_util::sync::CancellationToken;

    let server = server();
    let snapshots = server.accessory_radios.snapshots.clone();
    let mut native = AccessoryRadioInfo {
        radio: AccessoryRadio::Native {
            id: "00:11:22:33:44:55".into(),
        },
        name: "native".into(),
        is_default: true,
        available: true,
        accessory_supported: true,
        connected_accessories: 8,
        connecting_accessories: 1,
        connected_trackers: 0,
        capacity: None,
        accessory_capacity: None,
        connections: Vec::new(),
        nearby: Vec::new(),
        problem: None,
    };
    snapshots.send_replace(vec![native.clone()]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let task = tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(ServiceServer::new(server.clone()))
            .add_service(InternalServer::new(server))
            .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown.cancelled())
            .await
            .unwrap();
    });
    let original = InternalClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let mut client = original.clone();
    drop(original);
    let decoded: Vec<AccessoryRadioInfo> = client
        .get_accessory_radios(EmptyRequest {})
        .await
        .unwrap()
        .into_inner()
        .try_into()
        .unwrap();
    assert_eq!(decoded[0].connected_accessories, 8);
    assert_eq!(decoded[0].connecting_accessories, 1);
    assert_eq!(decoded[0].capacity, None);
    let mut stream = client
        .subscribe_accessory_radios(EmptyRequest {})
        .await
        .unwrap()
        .into_inner();
    stream.message().await.unwrap().unwrap();
    native.available = false;
    native.connected_accessories = 0;
    native.connecting_accessories = 0;
    native.problem = Some(AccessoryProblem::RadioOff);
    native.connections.push(AccessoryConnectionInfo {
        address: [7; 6],
        state: AccessoryConnectionState::RadioUnavailable,
        problem: Some(AccessoryProblem::RadioOff),
        firmware_version: None,
    });
    snapshots.send_replace(vec![native.clone()]);
    let decoded: Vec<AccessoryRadioInfo> =
        tokio::time::timeout(std::time::Duration::from_secs(2), stream.message())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .try_into()
            .unwrap();
    assert_eq!(decoded, vec![native]);
    let error = client
        .enroll_accessory(EnrollAccessoryRequest {
            address: 1 << 48,
            name: "markers".to_owned(),
            ty: odyssey_hub_server_interface::AccessoryType::MarkerControlBoard as i32,
            radio: Some(AccessoryRadio::System.into()),
        })
        .await
        .unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);
    drop(stream);
    drop(client);
    cancel.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn the_screen_list_follows_the_calibrations() {
    use nalgebra::{Matrix3, Point3, UnitQuaternion};
    use odyssey_common::{MarkerPower, ScreenCalibration, ScreenId};
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{
        ScreenListReply, ScreenListRequest, SubscribeScreenListRequest,
    };
    use tonic::Request;

    let screen = |id: u8, homography| {
        let calibration = ScreenCalibration {
            marker_power: MarkerPower::default(),
            surface: None,
            rotation: UnitQuaternion::identity(),
            homography,
            object_points: [Point3::origin(); 6],
        };
        (ScreenId::new(id), calibration)
    };
    let half = Matrix3::from_diagonal(&[2.0, 2.0, 1.0].into());
    let screens = |reply: ScreenListReply| Vec::<common::ScreenInfo>::try_from(reply).unwrap();
    let server = server();
    let mut lists = server
        .subscribe_screen_list(Request::new(SubscribeScreenListRequest {}))
        .await
        .unwrap()
        .into_inner();
    let first = lists.next().await.unwrap().unwrap();
    assert!(screens(first).is_empty(), "nothing is calibrated yet");

    // The last one has no corners, so an app can't use it.
    let calibrations = [
        screen(1, Matrix3::identity()),
        screen(4, half),
        screen(5, Matrix3::zeros()),
    ];
    server
        .screen_calibrations
        .store(std::sync::Arc::new(calibrations.into_iter().collect()));
    let list = tokio::time::timeout(std::time::Duration::from_secs(2), lists.next())
        .await
        .expect("a new calibration is announced")
        .unwrap()
        .unwrap();
    let now = server
        .get_screen_list(Request::new(ScreenListRequest {}))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(list, now);
    let bottom_right = screens(list)
        .into_iter()
        .map(|s| (s.id.get(), s.bounds[3].x));
    assert_eq!(bottom_right.collect::<Vec<_>>(), [(1, 1.0), (4, 0.5)]);
}

#[tokio::test]
async fn rpc_arguments_are_rejected_before_narrowing_or_mutating_state() {
    use odyssey_hub_server_interface::internal_server::Internal as _;
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{
        Device, ReadConfigRequest, ReadRegisterRequest, ScreenInfoByIdRequest, SetShotDelayRequest,
        WriteConfigRequest, WriteRegisterRequest, WriteVendorRequest,
    };
    use tonic::{Code, Request};

    let server = server();
    let device = || {
        Some(Device {
            uuid: vec![1; 6],
            ..Default::default()
        })
    };
    let error = server
        .set_shot_delay(Request::new(SetShotDelayRequest {
            device: device(),
            delay_ms: 65536,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);
    assert_eq!(server.shot_delays.get([1; 6]), None);
    server
        .set_shot_delay(Request::new(SetShotDelayRequest {
            device: device(),
            delay_ms: u32::from(u16::MAX),
        }))
        .await
        .unwrap();
    assert_eq!(server.shot_delays.get([1; 6]), Some(u16::MAX));

    let error = server
        .get_screen_info_by_id(Request::new(ScreenInfoByIdRequest { id: 256 }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);

    let error = server
        .read_register(Request::new(ReadRegisterRequest {
            device: device(),
            port: 0,
            bank: 256,
            address: 0,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);
    let error = server
        .write_register(Request::new(WriteRegisterRequest {
            device: device(),
            port: 2,
            bank: 0,
            address: 0,
            data: 0,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);

    let error = server
        .read_config(Request::new(ReadConfigRequest {
            device: device(),
            kind: 256,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);
    let error = server
        .write_config(Request::new(WriteConfigRequest {
            device: device(),
            kind: 0,
            value: 256,
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);

    let error = server
        .write_vendor(Request::new(WriteVendorRequest {
            device: device(),
            tag: 0x181,
            data: vec![],
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);
    let error = server
        .write_vendor(Request::new(WriteVendorRequest {
            device: device(),
            tag: 0x81,
            data: vec![0; 99],
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);

    let error = server
        .reset_zero(Request::new(Device {
            uuid: vec![1; 7],
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidArgument);
}

#[tokio::test]
async fn a_zero_call_answers_with_what_came_of_it() {
    use odyssey_hub_common::zero::ZeroOutcome;
    use odyssey_hub_server_interface::Device;
    use odyssey_hub_server_interface::internal_server::Internal as _;
    use odyssey_hub_server_interface::service_server::Service as _;
    use tonic::Request;

    let full = ZeroOutcome::NotSaved("the disk is full".to_owned());
    let server = server();
    let tracker = crate::device_list::tests::device(1);
    let device = Device {
        uuid: tracker.uuid.to_vec(),
        ..Default::default()
    };
    let (commands, mut tracker_task) = mpsc::channel(4);
    server.device_list.serve(tracker, commands);
    let answer = full.clone();
    tokio::spawn(async move {
        while let Some(command) = tracker_task.recv().await {
            let (reply, outcome) = match command {
                DeviceTaskMessage::SaveZero(reply) => (reply, answer.clone()),
                DeviceTaskMessage::UndoZeroChange(reply) => (reply, ZeroOutcome::NothingToPutBack),
                other => panic!("nobody sent {other:?}"),
            };
            reply.send(Ok(outcome)).expect("the call waits for it");
        }
    });
    let saved = server.save_zero(Request::new(device.clone())).await;
    assert_eq!(ZeroOutcome::from(saved.unwrap().into_inner()), full);
    let undone = server.undo_zero_change(Request::new(device)).await;
    let undone = ZeroOutcome::from(undone.unwrap().into_inner());
    assert_eq!(undone, ZeroOutcome::NothingToPutBack);
}

/// A tracker's task can be seconds behind with its messages. A delay sent through them would
/// then replace the one that was set after it.
#[tokio::test]
async fn a_shot_delay_never_waits_for_the_trackers_task() {
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{Device, SetShotDelayRequest};
    use tonic::Request;

    let server = server();
    let tracker = crate::device_list::tests::device(1);
    let uuid = tracker.uuid;
    let (commands, mut tracker_task) = mpsc::channel(4);
    server.device_list.serve(tracker, commands);
    for delay_ms in [10, 20] {
        server
            .set_shot_delay(Request::new(SetShotDelayRequest {
                device: Some(Device {
                    uuid: uuid.to_vec(),
                    ..Default::default()
                }),
                delay_ms,
            }))
            .await
            .unwrap();
    }
    assert_eq!(server.shot_delay_or_default(uuid).await, 20);
    assert!(tracker_task.try_recv().is_err(), "nothing can set 10 again");
}

#[tokio::test]
async fn event_rpc_demand_aggregates_screens_and_releases_idle_disconnected_clients() {
    use odyssey_hub_server_interface::service_client::ServiceClient;
    use odyssey_hub_server_interface::service_server::ServiceServer;
    use odyssey_hub_server_interface::{HoldMarkersRequest, SubscribeEventsRequest};
    use tokio_stream::wrappers::TcpListenerStream;
    use tokio_util::sync::CancellationToken;

    use crate::accessories::MarkerDemandCounts;

    async fn expect_counts(
        demand: &mut watch::Receiver<MarkerDemandCounts>,
        expected: MarkerDemandCounts,
    ) {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            demand.wait_for(|counts| *counts == expected),
        )
        .await
        .expect("RPC demand transition timed out")
        .unwrap();
    }

    let server = server();
    let mut demand = server.marker_demand.subscribe();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let cancel = CancellationToken::new();
    let shutdown = cancel.clone();
    let task = tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(ServiceServer::new(server))
            .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown.cancelled())
            .await
            .unwrap();
    });
    let mut client = ServiceClient::connect(format!("http://{address}"))
        .await
        .unwrap();
    let passive = client
        .subscribe_events(SubscribeEventsRequest {
            passive_tracking: true,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    expect_counts(&mut demand, [0; 6]).await;
    let all = client
        .subscribe_events(SubscribeEventsRequest::default())
        .await
        .unwrap()
        .into_inner();
    expect_counts(&mut demand, [1; 6]).await;
    let last_screen = odyssey_common::MAX_SCREEN_ID;
    let scoped = client
        .subscribe_events(SubscribeEventsRequest {
            screen_id: Some(u32::from(last_screen)),
            ..Default::default()
        })
        .await
        .unwrap()
        .into_inner();
    let mut expected = [1; 6];
    expected[usize::from(last_screen)] = 2;
    expect_counts(&mut demand, expected).await;
    let invalid = client
        .subscribe_events(SubscribeEventsRequest {
            screen_id: Some(u32::from(last_screen) + 1),
            ..Default::default()
        })
        .await
        .err()
        .unwrap();
    assert_eq!(invalid.code(), tonic::Code::InvalidArgument);
    expect_counts(&mut demand, expected).await;
    drop(all);
    let mut expected = [0; 6];
    expected[usize::from(last_screen)] = 1;
    expect_counts(&mut demand, expected).await;
    drop(scoped);
    expect_counts(&mut demand, [0; 6]).await;
    let hold = client
        .hold_markers(HoldMarkersRequest { screen_id: 0 })
        .await
        .unwrap()
        .into_inner();
    let mut held = [0; 6];
    held[0] = 1;
    expect_counts(&mut demand, held).await;
    drop(hold);
    expect_counts(&mut demand, [0; 6]).await;
    drop(passive);
    drop(client);
    cancel.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn cancelling_event_consumer_releases_demand_without_device_events() {
    use odyssey_hub_server_interface::SubscribeEventsRequest;
    use odyssey_hub_server_interface::service_server::Service as _;
    use tonic::Request;

    let server = server();
    let mut demand = server.marker_demand.subscribe();
    let stream = server
        .subscribe_events(Request::new(SubscribeEventsRequest::default()))
        .await
        .unwrap()
        .into_inner();
    let task = tokio::spawn(async move {
        let _stream = stream;
        std::future::pending::<()>().await;
    });
    assert_eq!(*demand.borrow_and_update(), [1; 6]);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(*demand.borrow(), [0; 6]);
}

#[test]
fn a_subscriber_gets_the_current_state_and_then_the_newest() {
    use futures::FutureExt as _;

    let state = watch::Sender::new(1);
    let mut replies = reply_stream(state.subscribe(), |value| value * 10);
    let mut next = || {
        replies
            .next()
            .now_or_never()
            .map(|reply| reply.transpose().unwrap())
    };
    state.send_replace(2);
    assert_eq!(
        next(),
        Some(Some(20)),
        "a change before the first reply counts"
    );
    assert_eq!(next(), None);
    state.send_replace(3);
    state.send_replace(4);
    drop(state);
    assert_eq!(next(), Some(Some(40)));
    assert_eq!(next(), Some(None), "the hub is gone");
}

#[test]
fn an_accessory_is_connected_only_as_it_is_saved() {
    use common::accessory::{AccessoryInfo, AccessoryRadio, AccessoryType};

    let magazine = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
    let renamed = AccessoryInfo {
        name: "renamed".to_owned(),
        ..magazine.clone()
    };
    let another_type = AccessoryInfo::with_defaults("magazine", AccessoryType::MantisX);
    let another_radio = AccessoryInfo {
        radio: AccessoryRadio::Dongle { id: "A".to_owned() },
        ..magazine.clone()
    };
    let used = |connected| AccessoryMap::from([([1; 6], (magazine.clone(), connected))]);
    for (saved, connections, connected) in [
        (&magazine, used(true), true),
        (&magazine, used(false), false),
        (&magazine, AccessoryMap::new(), false),
        (&renamed, used(true), true),
        (&another_type, used(true), false),
        (&another_radio, used(true), false),
    ] {
        let map = accessory_map(&[([1; 6], saved.clone())].into(), &connections);
        let expected = AccessoryMap::from([([1; 6], (saved.clone(), connected))]);
        assert_eq!(map, expected);
    }
    // One that is still pairing isn't saved yet.
    assert_eq!(
        accessory_map(&AccessoryInfoMap::new(), &used(true)),
        AccessoryMap::new()
    );
}

/// The accessory manager can see a connection come up while a change to the settings goes out.
#[tokio::test]
async fn subscribers_end_on_the_newest_accessory_map() {
    use common::accessory::{AccessoryAssignment, AccessoryInfo, AccessoryType};
    use futures::FutureExt as _;
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{
        AssignAccessoryRequest, ForgetAccessoryRequest, SubscribeAccessoryMapRequest,
    };
    use tonic::Request;

    let server = server();
    let mut info = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
    let added = info.clone();
    let add = |accessories: &mut AccessoryInfoMap| {
        accessories.insert([1; 6], added);
        Ok(())
    };
    let mut maps = server
        .subscribe_accessory_map(Request::new(SubscribeAccessoryMapRequest {}))
        .await
        .unwrap()
        .into_inner();
    let mut sent = || -> Option<AccessoryMap> {
        let reply = maps.next().now_or_never()?.unwrap().unwrap();
        Some(reply.try_into().unwrap())
    };
    assert_eq!(sent(), Some(AccessoryMap::new()));

    server.accessories.edit(add).await.unwrap();
    assert_eq!(sent(), Some([([1; 6], (info.clone(), false))].into()));

    let device = AccessoryAssignment::Device([1, 2, 3, 4, 5, 6]);
    server
        .assign_accessory(Request::new(AssignAccessoryRequest::from((
            [1; 6],
            Some(device),
        ))))
        .await
        .unwrap();
    // The manager doesn't know the new device yet.
    server
        .accessory_connections
        .send_replace([([1; 6], (info.clone(), true))].into());
    info.assign(Some(device)).unwrap();
    assert_eq!(sent(), Some([([1; 6], (info.clone(), true))].into()));
    server
        .accessory_connections
        .send_replace([([1; 6], (info.clone(), true))].into());
    assert_eq!(sent(), None, "nothing changed for a client");
    let disconnected = AccessoryMap::from([([1; 6], (info, false))]);
    server
        .accessory_connections
        .send_replace(disconnected.clone());
    assert_eq!(sent(), Some(disconnected));

    let forget = || Request::new(ForgetAccessoryRequest::from([1; 6]));
    server.forget_accessory(forget()).await.unwrap();
    assert_eq!(sent(), Some(AccessoryMap::new()));
    let missing = server.forget_accessory(forget()).await.unwrap_err();
    assert_eq!(missing.code(), tonic::Code::NotFound);
}

#[test]
fn unreported_versions_are_left_out_of_the_dongle_reply() {
    let dongle = DongleInfo {
        id: "serial".to_owned(),
        protocol_version: [0, 0, 0],
        firmware_version: [0, 4, 0],
        firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
        connected_devices: vec![[1; 6]],
        bonded_trackers: Vec::new(),
        state: DongleState::Ready,
    };

    let reply = dongle_list_reply_from(&[dongle]);

    let reply = &reply.dongle_list[0];
    assert_eq!(reply.protocol_version, None);
    assert_eq!(
        reply.firmware_version.as_ref().map(|v| (v.major, v.minor)),
        Some((0, 4))
    );
    assert_eq!(reply.connected_devices, vec![vec![1; 6]]);
}

#[test]
fn a_dongle_outside_the_protocol_range_reports_its_state() {
    let dongle = |state| DongleInfo {
        id: "serial".to_owned(),
        protocol_version: [0, 0, 0],
        firmware_version: [0, 0, 0],
        firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
        connected_devices: Vec::new(),
        bonded_trackers: Vec::new(),
        state,
    };

    let reply = dongle_list_reply_from(&[
        dongle(DongleState::UpdateRequired),
        dongle(DongleState::DesktopUpdateRequired),
        dongle(DongleState::Refused(Refusal::NoPermission)),
        dongle(DongleState::Refused(Refusal::InUse)),
    ]);

    let states: Vec<i32> = reply.dongle_list.iter().map(|d| d.state).collect();
    assert_eq!(
        states,
        [
            odyssey_hub_server_interface::DongleState::UpdateRequired as i32,
            odyssey_hub_server_interface::DongleState::DesktopUpdateRequired as i32,
            odyssey_hub_server_interface::DongleState::NoUsbPermission as i32,
            odyssey_hub_server_interface::DongleState::UsbInUse as i32,
        ]
    );
}
