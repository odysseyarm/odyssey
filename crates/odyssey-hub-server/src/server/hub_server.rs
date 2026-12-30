//! `HubServer`, the state the RPCs share with the device tasks, and the helpers that build
//! list replies and subscription streams from it.

use futures::stream::BoxStream;
use odyssey_hub_common as common;
use odyssey_hub_common::accessory::{AccessoryInfoMap, AccessoryMap};
use odyssey_hub_server_interface::{
    AccessoryMapReply, BondedTracker, DeviceListReply, Dongle, DongleListReply, FirmwareVersion,
};
use odyssey_usb::Refusal;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::WatchStream;
use tonic::Status;

use super::rpc_error::{RpcError, Task};
use super::shot_delays::ShotDelays;
use super::task_sender::TaskSender;
use crate::accessory_store::AccessoryStore;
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

    pub accessories: AccessoryStore,
    /// What the accessory manager works with, and whether each is connected. Only the manager writes
    /// it.
    pub accessory_connections: watch::Sender<AccessoryMap>,
    pub accessory_radios: crate::accessories::AccessoryRadios,

    /// Live dongles, kept apart from `device_list`.
    pub dongle_list: DongleList,

    /// Fires on every dongle list change.
    pub dongle_list_change_sender: watch::Sender<()>,

    /// Messages to the desktop app.
    pub app_message_sender: mpsc::UnboundedSender<crate::Message>,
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

    /// The paired accessories, and whether each is connected.
    pub(super) fn accessory_map(&self) -> AccessoryMap {
        accessory_map(
            &self.accessories.current(),
            &self.accessory_connections.borrow(),
        )
    }

    /// [`Self::accessory_map`] now and again after every change.
    pub(super) fn accessory_map_updates(
        &self,
    ) -> BoxStream<'static, Result<AccessoryMapReply, Status>> {
        let saved = self.accessories.subscribe();
        let connections = self.accessory_connections.subscribe();
        let changed = WatchStream::new(saved.clone())
            .map(drop)
            .merge(WatchStream::from_changes(connections.clone()).map(drop));
        let mut sent = None;
        Box::pin(changed.filter_map(move |()| {
            let map = accessory_map(&saved.borrow(), &connections.borrow());
            if sent.as_ref() == Some(&map) {
                return None;
            }
            sent = Some(map.clone());
            Some(Ok(map.into()))
        }))
    }
}

/// The accessories in `saved` with whether each is connected. A connection of the manager doesn't
/// count when it is of another type or over another radio, because the manager is about to end it.
fn accessory_map(saved: &AccessoryInfoMap, connections: &AccessoryMap) -> AccessoryMap {
    let entries = saved.iter().map(|(id, info)| {
        let connected = connections.get(id).is_some_and(|(used, connected)| {
            *connected && used.ty == info.ty && used.radio == info.radio
        });
        (*id, (info.clone(), connected))
    });
    entries.collect()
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
                bonded_trackers: d
                    .bonded_trackers
                    .iter()
                    .map(|tracker| BondedTracker {
                        address: tracker.address.to_vec(),
                        name: tracker.name.clone(),
                    })
                    .collect(),
                state: wire_state(d.state) as i32,
                control_protocol_version: None,
                firmware_version_string: d.firmware_identity.known().map(|v| v.to_string()),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests;
