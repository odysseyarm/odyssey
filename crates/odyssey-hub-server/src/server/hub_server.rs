//! `HubServer`, the state the RPCs share with the device tasks, and the helpers that build
//! list replies and subscription streams from it.

use std::sync::Arc;

use futures::stream::BoxStream;
use odyssey_hub_common as common;
use odyssey_hub_common::accessory::{AccessoryInfoMap, AccessoryMap};
use odyssey_hub_server_interface::{DeviceListReply, Dongle, DongleListReply, FirmwareVersion};
use odyssey_usb::Refusal;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::WatchStream;
use tonic::Status;

use super::rpc_error::{RpcError, Task};
use super::shot_delays::ShotDelays;
use super::task_sender::TaskSender;
use crate::device_list::DeviceList;
use crate::device_tasks::{DeviceTaskMessage, DongleInfo, DongleState, DongleTaskMessage};
use crate::dongle_list::DongleList;
use crate::screen_group_store::ScreenGroupStore;
use crate::screen_watch::ScreenCalibrations;

/// The gRPC service and the hub state it shares with the device tasks.
#[derive(Clone)]
pub(crate) struct HubServer {
    /// Live devices, kept current by the message forwarder.
    pub device_list: DeviceList,

    /// Low-level device events for every subscriber.
    pub event_sender: broadcast::Sender<common::events::Event>,
    pub marker_demand: crate::accessories::MarkerDemand,

    /// Fires on every device list change (connect, disconnect, update).
    pub device_list_change_sender: watch::Sender<()>,

    pub screen_calibrations: ScreenCalibrations,
    pub screen_groups: ScreenGroupStore,

    pub shot_delays: ShotDelays,

    /// The configured accessories and whether each is connected. The accessory manager changes it
    /// too, and every subscriber gets it whole.
    pub accessory_map: watch::Sender<AccessoryMap>,
    pub accessory_radios: crate::accessories::AccessoryRadios,
    pub accessory_config_lock: Arc<tokio::sync::Mutex<()>>,

    /// Live dongles, kept apart from `device_list`.
    pub dongle_list: DongleList,

    /// Fires on every dongle list change.
    pub dongle_list_change_sender: watch::Sender<()>,

    /// Messages to the desktop app.
    pub app_message_sender: mpsc::UnboundedSender<crate::Message>,
    /// Incoming accessory info, watched by the accessory manager.
    pub accessory_info_sender: watch::Sender<AccessoryInfoMap>,
}

impl HubServer {
    /// The command channel of a listed device's task.
    pub(super) fn device_task(
        &self,
        rpc: &'static str,
        uuid: [u8; 6],
    ) -> Result<TaskSender<DeviceTaskMessage>, RpcError> {
        let Some(sender) = self.device_list.task_sender(uuid) else {
            tracing::warn!("{rpc}: device {uuid:02x?} not found in device list");
            return Err(RpcError::NotFound(Task::Device));
        };
        Ok(TaskSender::new(Task::Device, sender))
    }

    /// The command channel of a listed dongle's task.
    pub(super) fn dongle_task(&self, id: &str) -> Result<TaskSender<DongleTaskMessage>, RpcError> {
        let sender = self
            .dongle_list
            .task_sender(id)
            .ok_or(RpcError::NotFound(Task::Dongle))?;
        Ok(TaskSender::new(Task::Dongle, sender))
    }

    pub(super) fn device_list_reply(&self) -> DeviceListReply {
        device_list_reply_from(&self.device_list)
    }

    pub(super) fn device_list_updates(
        &self,
    ) -> BoxStream<'static, Result<DeviceListReply, Status>> {
        let device_list = self.device_list.clone();
        reply_stream(self.device_list_change_sender.subscribe(), move |()| {
            device_list_reply_from(&device_list)
        })
    }

    pub(super) fn dongle_list_updates(
        &self,
    ) -> BoxStream<'static, Result<DongleListReply, Status>> {
        let dongle_list = self.dongle_list.clone();
        reply_stream(self.dongle_list_change_sender.subscribe(), move |()| {
            dongle_list_reply_from(&dongle_list.snapshot())
        })
    }

    pub(super) async fn shot_delay_or_default(&self, uuid: [u8; 6]) -> u16 {
        if let Some(ms) = self.shot_delays.get(uuid) {
            return ms;
        }
        crate::tracker_settings::saved_shot_delay(uuid)
            .await
            .unwrap_or(0)
    }

    /// Saves the configured accessories, then tells the clients and the accessory manager.
    /// `_editing` is the lock on `accessory_config_lock`, held since `accessories` was read.
    pub(super) async fn store_accessory_info(
        &self,
        _editing: &tokio::sync::MutexGuard<'_, ()>,
        accessories: AccessoryInfoMap,
    ) -> Result<(), RpcError> {
        save_accessory_info(&accessories).await.map_err(|error| {
            RpcError::Failed(format!("failed to save accessory info map: {error}"))
        })?;
        self.merge_accessory_info(accessories.clone());
        self.accessory_info_sender.send_replace(accessories);
        Ok(())
    }

    /// Takes new accessory info into the shared map. A changed accessory type needs a
    /// new notification subscription, so it does not keep its connected flag.
    fn merge_accessory_info(&self, info: AccessoryInfoMap) {
        self.accessory_map.send_modify(|map| {
            map.retain(|id, _| info.contains_key(id));
            for (id, info) in info {
                let connected = map.get(&id).is_some_and(|(previous, connected)| {
                    previous.ty == info.ty && previous.radio == info.radio && *connected
                });
                map.insert(id, (info, connected));
            }
        });
    }
}

/// Sends a client the reply built from the current value of `state`, and again after every change.
/// A client that falls behind gets the newest value next.
pub(super) fn reply_stream<T: Clone + Send + Sync + 'static, Reply: 'static>(
    state: watch::Receiver<T>,
    reply: impl Fn(T) -> Reply + Send + 'static,
) -> BoxStream<'static, Result<Reply, Status>> {
    Box::pin(WatchStream::new(state).map(reply).map(Ok))
}

fn device_list_reply_from(device_list: &DeviceList) -> DeviceListReply {
    DeviceListReply {
        device_list: device_list.snapshot().into_iter().map(Into::into).collect(),
    }
}

/// The version as the protocol carries it: all zeros means the device never said.
fn reported_version<T>(version: [T; 3]) -> Option<FirmwareVersion>
where
    T: Copy + Default + PartialEq + Into<u32>,
{
    if version == [T::default(); 3] {
        return None;
    }
    Some(FirmwareVersion {
        major: version[0].into(),
        minor: version[1].into(),
        patch: version[2].into(),
    })
}

fn wire_state(state: DongleState) -> odyssey_hub_server_interface::DongleState {
    use odyssey_hub_server_interface::DongleState as Wire;
    match state {
        DongleState::Ready => Wire::Ready,
        DongleState::UpdateRequired => Wire::UpdateRequired,
        DongleState::DesktopUpdateRequired => Wire::DesktopUpdateRequired,
        DongleState::Refused(Refusal::NoPermission) => Wire::NoUsbPermission,
        DongleState::Refused(Refusal::InUse) => Wire::UsbInUse,
    }
}

#[expect(
    deprecated,
    reason = "released SDK clients still decode the retired field"
)]
fn dongle_list_reply_from(dongles: &[DongleInfo]) -> DongleListReply {
    DongleListReply {
        dongle_list: dongles
            .iter()
            .map(|d| Dongle {
                id: d.id.clone(),
                firmware_version: reported_version(d.firmware_version),
                connected_devices: d
                    .connected_devices
                    .iter()
                    .map(|addr| addr.to_vec())
                    .collect(),
                protocol_version: reported_version(d.protocol_version),
                bonded_devices: d.bonded_devices.iter().map(|addr| addr.to_vec()).collect(),
                state: wire_state(d.state) as i32,
                control_protocol_version: None,
                firmware_version_string: d.firmware_identity.known().map(|v| v.to_string()),
            })
            .collect(),
    }
}

/// Saves the configured accessories, leaving simulated ones out of the user's own files.
async fn save_accessory_info(info: &AccessoryInfoMap) -> Result<(), common::config::ConfigError> {
    #[cfg(feature = "sim")]
    let info = &info
        .iter()
        .filter(|(address, _)| crate::sim::persists(**address))
        .map(|(address, info)| (*address, info.clone()))
        .collect();
    common::config::accessory_map_save_async(info).await
}

#[cfg(test)]
mod tests {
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
            accessory_map: watch::Sender::default(),
            accessory_radios: crate::accessories::AccessoryRadios::new().0,
            accessory_config_lock: Arc::default(),
            dongle_list: DongleList::default(),
            dongle_list_change_sender: watch::Sender::default(),
            app_message_sender: mpsc::unbounded_channel().0,
            accessory_info_sender: watch::channel(AccessoryInfoMap::new()).0,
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
            error: None,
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
                .serve_with_incoming_shutdown(
                    TcpListenerStream::new(listener),
                    shutdown.cancelled(),
                )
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
        native.error = Some("org.bluez.Error.NotReady: adapter powered off".into());
        native.connections.push(AccessoryConnectionInfo {
            address: [7; 6],
            state: AccessoryConnectionState::RadioUnavailable,
            error: Some("org.bluez.Error.NotReady: adapter powered off".into()),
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
                info: Some(
                    common::accessory::AccessoryInfo::with_defaults(
                        "markers",
                        common::accessory::AccessoryType::MarkerControlBoard,
                    )
                    .into(),
                ),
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
            .store(Arc::new(calibrations.into_iter().collect()));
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
            Device, ReadConfigRequest, ReadRegisterRequest, ScreenInfoByIdRequest,
            SetShotDelayRequest, WriteConfigRequest, WriteRegisterRequest, WriteVendorRequest,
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
                    DeviceTaskMessage::UndoZeroChange(reply) => {
                        (reply, ZeroOutcome::NothingToPutBack)
                    }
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
                .serve_with_incoming_shutdown(
                    TcpListenerStream::new(listener),
                    shutdown.cancelled(),
                )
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
    fn accessory_info_replacement_removes_absent_entries_and_keeps_connection_state() {
        use common::accessory::{AccessoryInfo, AccessoryType};

        let server = server();
        let old = AccessoryInfo::with_defaults("old", AccessoryType::DryFireMag);
        let updated = AccessoryInfo::with_defaults("updated", AccessoryType::MantisX);
        server
            .accessory_map
            .send_replace([([1; 6], (old.clone(), true)), ([2; 6], (old, false))].into());

        server.merge_accessory_info([([1; 6], updated.clone())].into());
        assert_eq!(
            *server.accessory_map.borrow(),
            [([1; 6], (updated, false))].into()
        );
    }

    /// The accessory manager can see a connection come up while a change to the settings goes out.
    #[tokio::test]
    async fn subscribers_end_on_the_newest_accessory_map() {
        use common::accessory::{AccessoryInfo, AccessoryType};
        use futures::FutureExt as _;
        use odyssey_hub_server_interface::SubscribeAccessoryMapRequest;
        use odyssey_hub_server_interface::service_server::Service as _;

        let server = server();
        let info = AccessoryInfo::with_defaults("magazine", AccessoryType::DryFireMag);
        let mut maps = server
            .subscribe_accessory_map(tonic::Request::new(SubscribeAccessoryMapRequest {}))
            .await
            .unwrap()
            .into_inner();
        let mut sent = || -> Option<AccessoryMap> {
            let reply = maps.next().now_or_never()?.unwrap().unwrap();
            Some(reply.try_into().unwrap())
        };
        assert_eq!(sent(), Some(AccessoryMap::new()));

        server.merge_accessory_info([([1; 6], info.clone())].into());
        assert_eq!(sent(), Some([([1; 6], (info.clone(), false))].into()));

        server.merge_accessory_info([([1; 6], info.clone())].into());
        server.accessory_map.send_modify(|map| {
            map.insert([1; 6], (info.clone(), true));
        });
        assert_eq!(sent(), Some([([1; 6], (info, true))].into()));
        assert_eq!(sent(), None, "nothing older follows");
    }

    #[test]
    fn unreported_versions_are_left_out_of_the_dongle_reply() {
        let dongle = DongleInfo {
            id: "serial".to_owned(),
            protocol_version: [0, 0, 0],
            firmware_version: [0, 4, 0],
            firmware_identity: odyssey_hub_common::firmware_version::FirmwareVersion::default(),
            connected_devices: vec![[1; 6]],
            bonded_devices: Vec::new(),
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
            bonded_devices: Vec::new(),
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
}
