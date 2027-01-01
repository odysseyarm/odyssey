use odyssey_hub_common as common;
use odyssey_hub_common::accessory::AccessoryProblem;
use tokio::sync::{mpsc, watch};

use super::*;
use crate::device_tasks::DeviceTaskMessage;
use crate::hub_service::hub;

fn server() -> Rpc {
    Rpc(hub())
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
    let snapshots = server.0.accessory_radios.snapshots.clone();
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
        .0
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
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{
        Device, ReadRegisterRequest, ScreenInfoByIdRequest, SetShotDelayRequest,
        WriteRegisterRequest, WriteVendorRequest,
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
    assert_eq!(server.0.device([1; 6]).shot_lookback().await, 0);
    server
        .set_shot_delay(Request::new(SetShotDelayRequest {
            device: device(),
            delay_ms: u32::from(u16::MAX),
        }))
        .await
        .unwrap();
    assert_eq!(server.0.device([1; 6]).shot_lookback().await, u16::MAX);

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
    server.0.device_list.serve(tracker, commands);
    let answer = full.clone();
    tokio::spawn(async move {
        let Some(DeviceTaskMessage::SaveZero(reply)) = tracker_task.recv().await else {
            panic!("nobody sent anything else");
        };
        reply.send(Ok(answer)).expect("the call waits for it");
    });
    let saved = server.save_zero(Request::new(device)).await;
    assert_eq!(ZeroOutcome::from(saved.unwrap().into_inner()), full);
}

/// Apps can't know the sight offset that the user measured.
#[tokio::test]
async fn an_app_that_gives_no_sight_offset_keeps_the_one_of_the_tracker() {
    use nalgebra::Translation3;
    use odyssey_hub_common::zero::ZeroOutcome;
    use odyssey_hub_server_interface::service_server::Service as _;
    use odyssey_hub_server_interface::{Device, Vector2, Vector3, ZeroRequest};
    use tonic::Request;

    let server = server();
    let tracker = crate::device_list::tests::device(1);
    let uuid = tracker.uuid.to_vec();
    let (commands, mut tracker_task) = mpsc::channel(4);
    server.0.device_list.serve(tracker, commands);
    let sights = tokio::spawn(async move {
        let mut sights = Vec::new();
        while let Some(command) = tracker_task.recv().await {
            let DeviceTaskMessage::Zero {
                translation, reply, ..
            } = command
            else {
                panic!("nobody sent {command:?}");
            };
            sights.push(translation);
            reply.send(Ok(ZeroOutcome::Done)).expect("the call waits");
        }
        sights
    });
    let sight = Vector3 {
        x: 0.0,
        y: 0.05,
        z: 0.0,
    };
    for translation in [Some(sight), None] {
        let request = ZeroRequest {
            device: Some(Device {
                uuid: uuid.clone(),
                ..Default::default()
            }),
            translation,
            target: Some(Vector2 { x: 0.5, y: 0.5 }),
            tracking_event: None,
        };
        server.zero(Request::new(request)).await.unwrap();
    }
    drop(server);
    let given = Translation3::new(0.0, 0.05, 0.0);
    assert_eq!(sights.await.unwrap(), [Some(given), None]);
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
    let mut demand = server.0.marker_demand.subscribe();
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
    let mut demand = server.0.marker_demand.subscribe();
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

/// Desktop asks before it closes while an app needs the hub.
#[tokio::test]
async fn an_app_uses_the_hub_as_long_as_it_follows_the_trackers() {
    use odyssey_hub_server_interface::SubscribeEventsRequest;
    use odyssey_hub_server_interface::service_server::Service as _;
    use tonic::Request;

    let server = server();
    let follow = async |passive_tracking| {
        let request = SubscribeEventsRequest {
            passive_tracking,
            screen_id: None,
        };
        let events = server.subscribe_events(Request::new(request)).await;
        events.unwrap().into_inner()
    };
    let watching = follow(true).await;
    assert!(!server.0.is_used_by_apps(), "one that only watches");
    let games = [follow(false).await, follow(false).await];
    drop(watching);
    for game in games {
        assert!(server.0.is_used_by_apps());
        drop(game);
    }
    assert!(!server.0.is_used_by_apps());
}
