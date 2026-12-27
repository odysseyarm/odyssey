use std::sync::Arc;

use odyssey_hub_common::device::{Device, DfuMode, Transport};
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::device_tasks::DeviceTaskMessage;

struct Entry {
    device: Device,
    commands: mpsc::Sender<DeviceTaskMessage>,
    // A DFU-only USB connection has no handler to merge with the radio handler.
    usb: Option<Box<Device>>,
}

fn dfu_only(device: &Device) -> bool {
    device.transport == Transport::Usb && !device.control && device.dfu != DfuMode::None
}

impl Entry {
    fn visible(&self) -> &Device {
        self.usb.as_deref().unwrap_or(&self.device)
    }

    fn replace(&mut self, device: Device) {
        if dfu_only(&device) && self.device.transport == Transport::UsbMux {
            self.usb = Some(Box::new(device));
        } else {
            let previous = std::mem::replace(&mut self.device, device);
            if self.device.transport != Transport::UsbMux {
                self.usb = None;
            } else if dfu_only(&previous) {
                self.usb = Some(Box::new(previous));
            }
        }
    }
}

/// The connected devices, each with the channel that reaches its device task.
///
/// Cloning shares the list. Devices are identified by UUID alone, the transport
/// is only a property of the entry. No method holds the lock across an await.
#[derive(Clone, Default)]
pub(crate) struct DeviceList(Arc<Mutex<Vec<Entry>>>);

impl DeviceList {
    pub(crate) fn snapshot(&self) -> Vec<Device> {
        self.0
            .lock()
            .iter()
            .map(|entry| entry.visible().clone())
            .collect()
    }

    pub(crate) fn find(&self, uuid: [u8; 6]) -> Option<Device> {
        let entries = self.0.lock();
        let entry = entries.iter().find(|entry| entry.device.uuid == uuid)?;
        Some(entry.visible().clone())
    }

    /// The channel to a device's task, if the device is listed.
    pub(crate) fn task_sender(&self, uuid: [u8; 6]) -> Option<mpsc::Sender<DeviceTaskMessage>> {
        let entries = self.0.lock();
        let entry = entries.iter().find(|entry| entry.device.uuid == uuid)?;
        Some(entry.commands.clone())
    }

    /// Adds a device, or replaces the listed one with the same UUID. A reconnect
    /// without a command channel keeps the channel the entry already has.
    pub(crate) fn upsert(&self, device: Device, commands: Option<mpsc::Sender<DeviceTaskMessage>>) {
        let mut entries = self.0.lock();
        if let Some(entry) = entries.iter_mut().find(|e| e.device.uuid == device.uuid) {
            entry.replace(device);
            if let Some(commands) = commands {
                entry.commands = commands;
            }
            return;
        }
        entries.push(Entry {
            device,
            commands: commands.unwrap_or_else(|| mpsc::channel(1).0),
            usb: None,
        });
    }

    pub(crate) fn remove(&self, device: &Device) {
        let uuid = device.uuid;
        let mut entries = self.0.lock();
        let Some(index) = entries.iter().position(|entry| entry.device.uuid == uuid) else {
            tracing::warn!("Device {uuid:02x?} not found in device list for disconnect");
            return;
        };
        let entry = &mut entries[index];
        if let Some(usb) = entry.usb.take() {
            if !dfu_only(device) {
                entry.device = *usb;
            }
            return;
        }
        if dfu_only(device) != dfu_only(&entry.device) {
            return;
        }
        tracing::info!("Removing device {uuid:02x?} from device list (index {index})");
        entries.remove(index);
    }

    /// Replaces the listed device that has the same UUID, keeping its channel.
    pub(crate) fn update(&self, updated: Device) {
        let mut entries = self.0.lock();
        let Some(entry) = entries.iter_mut().find(|e| e.device.uuid == updated.uuid) else {
            tracing::warn!(
                "Device {:02x?} not found in device list for update",
                updated.uuid
            );
            return;
        };
        tracing::info!("Updating device {:02x?} state", updated.uuid);
        entry.replace(updated);
    }

    pub(crate) fn rename(&self, uuid: [u8; 6], name: &str) {
        let mut entries = self.0.lock();
        if let Some(entry) = entries.iter_mut().find(|entry| entry.device.uuid == uuid) {
            entry.device.name = Device::name_bytes(name);
            if let Some(usb) = &mut entry.usb {
                usb.name = entry.device.name;
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use odyssey_hub_common::device::{DeviceGate, EventsTransport};
    use odyssey_hub_common::firmware_version::FirmwareVersion;

    use super::*;

    pub(crate) fn device(uuid_tail: u8) -> Device {
        Device {
            uuid: [0, 0, 0, 0, 0, uuid_tail],
            transport: Transport::Usb,
            control: false,
            dfu: DfuMode::None,
            auto_transport: false,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: [0; 3],
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0,
            name: Device::name_bytes(""),
            netcore_known: false,
            netcore_version: FirmwareVersion::default(),
            bootloader_version: FirmwareVersion::default(),
            gate: DeviceGate::None,
            availability: odyssey_hub_common::device::DeviceAvailability::default(),
        }
    }

    #[test]
    fn upsert_without_a_channel_keeps_the_existing_one() {
        let list = DeviceList::default();
        let (commands, mut received) = mpsc::channel(1);
        list.upsert(device(1), Some(commands));

        let mut reconnected = device(1);
        reconnected.events_connected = true;
        list.upsert(reconnected, None);

        assert_eq!(list.snapshot().len(), 1);
        assert!(
            list.find([0, 0, 0, 0, 0, 1])
                .is_some_and(|d| d.events_connected)
        );
        let sender = list
            .task_sender([0, 0, 0, 0, 0, 1])
            .expect("device is listed");
        sender
            .try_send(DeviceTaskMessage::ClearZero)
            .expect("original channel is kept");
        received.try_recv().expect("the clear was forwarded");
    }

    #[test]
    fn control_only_device_is_listed_with_an_unusable_channel() {
        let list = DeviceList::default();
        list.upsert(device(2), None);

        let sender = list
            .task_sender([0, 0, 0, 0, 0, 2])
            .expect("device is listed");
        assert!(sender.try_send(DeviceTaskMessage::ClearZero).is_err());
    }

    #[test]
    fn remove_and_update_only_touch_the_matching_uuid() {
        let list = DeviceList::default();
        list.upsert(device(1), None);
        list.upsert(device(2), None);

        let mut changed = device(2);
        changed.firmware_version = [1, 2, 3];
        list.update(changed);
        list.update(device(9));
        list.remove(&device(1));
        list.remove(&device(9));

        let remaining = list.snapshot();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].uuid, [0, 0, 0, 0, 0, 2]);
        assert_eq!(remaining[0].firmware_version, [1, 2, 3]);
    }

    #[test]
    fn usb_update_and_radio_links_disconnect_independently() {
        let mut usb = device(1);
        usb.gate = DeviceGate::UpdateRequired;
        usb.dfu = DfuMode::Application;
        let mut radio = usb.clone();
        radio.transport = Transport::UsbMux;
        radio.dfu = DfuMode::None;
        for (first, second) in [(&usb, &radio), (&radio, &usb)] {
            for (gone, remaining) in [(&usb, &radio), (&radio, &usb)] {
                let list = DeviceList::default();
                list.upsert(first.clone(), None);
                list.upsert(second.clone(), None);
                list.update(radio.clone());
                assert_eq!(list.snapshot().len(), 1);
                assert_eq!(list.snapshot()[0].dfu, DfuMode::Application);
                list.remove(gone);
                let visible = list.find(usb.uuid).expect("the other link is still live");
                assert_eq!(visible.transport, remaining.transport);
                assert_eq!(visible.dfu, remaining.dfu);
                list.remove(remaining);
                assert_eq!(list.snapshot(), [] as [Device; 0]);
            }
        }
    }

    #[test]
    fn rename_truncates_to_the_name_buffer() {
        let list = DeviceList::default();
        list.upsert(device(1), None);

        list.rename([0, 0, 0, 0, 0, 1], &"n".repeat(40));

        let renamed = list.find([0, 0, 0, 0, 0, 1]).expect("device is listed");
        assert_eq!(renamed.name(), "n".repeat(32));
    }
}
