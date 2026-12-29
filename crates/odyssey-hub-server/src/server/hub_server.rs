//! `HubServer`, the state the RPCs share with the device tasks, and the helpers that build
//! list replies and subscription streams from it.

use std::sync::Arc;

use futures::stream::BoxStream;
use odyssey_hub_common as common;
use odyssey_hub_common::accessory::{AccessoryInfoMap, AccessoryMap};
use odyssey_hub_server_interface::{
    BondedTracker, DeviceListReply, Dongle, DongleListReply, FirmwareVersion,
};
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
mod tests;
