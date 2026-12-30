use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::DongleInfo;
use tokio::sync::{mpsc, watch};

use crate::device_list::{DeviceList, Finder};
use crate::device_tasks::{self, DeviceTaskMessage, DongleTaskMessage};
use crate::dongle_list::DongleList;

/// Applies what the device tasks report to the shared device and dongle lists,
/// then tells list subscribers that something changed.
///
/// Every method runs to completion without awaiting, so the list locks are
/// never held across a suspension point.
pub(crate) struct MessageForwarder {
    pub device_list: DeviceList,
    pub dongle_list: DongleList,
    pub device_list_changed: watch::Sender<()>,
    pub dongle_list_changed: watch::Sender<()>,
}

impl MessageForwarder {
    pub(crate) fn forward(&self, message: device_tasks::Message) {
        match message {
            device_tasks::Message::Connect(device, commands) => {
                self.device_connected(device, commands);
            }
            device_tasks::Message::Disconnect(device) => self.device_disconnected(device.uuid),
            device_tasks::Message::UpdateDevice(device) => self.device_updated(device),
            device_tasks::Message::Found(finder, device) => self.device_found(finder, device),
            device_tasks::Message::Lost(finder, uuid) => self.device_lost(&finder, uuid),
            device_tasks::Message::UpdateName(uuid, name) => self.device_renamed(uuid, &name),
            device_tasks::Message::DongleConnect(info, commands) => {
                self.dongle_connected(info, commands);
            }
            device_tasks::Message::DongleUpdate(info) => self.dongle_updated(info),
            device_tasks::Message::DongleDisconnect(id) => self.dongle_disconnected(&id),
        }
    }

    fn device_connected(&self, device: Device, commands: mpsc::Sender<DeviceTaskMessage>) {
        tracing::info!("Device {:02x?} connected", device.uuid);
        self.device_list.serve(device, commands);
        self.device_list_changed.send_replace(());
    }

    fn device_disconnected(&self, uuid: [u8; 6]) {
        tracing::info!("Device {uuid:02x?} disconnected");
        self.device_list.release(uuid);
        self.device_list_changed.send_replace(());
    }

    fn device_found(&self, finder: Finder, device: Device) {
        tracing::info!("{finder:?} found device {:02x?}", device.uuid);
        self.device_list.add_found(finder, device);
        self.device_list_changed.send_replace(());
    }

    fn device_lost(&self, finder: &Finder, uuid: [u8; 6]) {
        tracing::info!("{finder:?} lost device {uuid:02x?}");
        self.device_list.remove_found(finder, uuid);
        self.device_list_changed.send_replace(());
    }

    fn device_updated(&self, device: Device) {
        let uuid = device.uuid;
        tracing::info!("Processing device update for {uuid:02x?}");
        self.device_list.update(device);
        tracing::info!("Sending list_change notification for update of {uuid:02x?}");
        self.device_list_changed.send_replace(());
    }

    fn device_renamed(&self, uuid: [u8; 6], name: &str) {
        self.device_list.rename(uuid, name);
        self.device_list_changed.send_replace(());
        if self.dongle_list.rename_tracker(uuid, name) {
            self.dongle_list_changed.send_replace(());
        }
    }

    fn dongle_connected(&self, info: DongleInfo, commands: mpsc::Sender<DongleTaskMessage>) {
        tracing::info!("Processing dongle connect: {}", info.id);
        self.dongle_list.upsert(info, commands);
        self.dongle_list_changed.send_replace(());
    }

    fn dongle_updated(&self, info: DongleInfo) {
        tracing::debug!(
            "Processing dongle update: {} ({} connected devices)",
            info.id,
            info.connected_devices.len()
        );
        self.dongle_list.update(info);
        self.dongle_list_changed.send_replace(());
    }

    fn dongle_disconnected(&self, id: &str) {
        tracing::info!("Processing dongle disconnect: {id}");
        self.dongle_list.remove(id);
        self.dongle_list_changed.send_replace(());
    }
}
