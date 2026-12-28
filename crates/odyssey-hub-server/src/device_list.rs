use std::collections::BTreeMap;
use std::sync::Arc;

use odyssey_hub_common::device::Device;
use parking_lot::Mutex;
use tokio::sync::mpsc;

use crate::device_tasks::DeviceTaskMessage;

/// What found a unit that has no handler, for example because its firmware is too old. When several
/// did, the list shows the one that comes first here.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Finder {
    /// The scan of this computer's USB ports. A unit can be updated over its cable, so this goes
    /// before a handler that has the unit's Bluetooth link.
    Cable,
    /// The same scan, for a unit that the system doesn't let the hub open. The user has to do
    /// something about its cable before anything else, unless it works over Bluetooth.
    RefusedCable,
    /// The dongle with this id.
    Dongle(String),
    /// This computer's own Bluetooth.
    SystemBluetooth,
}

/// A unit that has a handler.
struct Served {
    device: Device,
    commands: mpsc::Sender<DeviceTaskMessage>,
}

/// What each party that knows a unit says about it.
struct Entry {
    uuid: [u8; 6],
    served: Option<Served>,
    found: BTreeMap<Finder, Device>,
}

impl Entry {
    fn shown(&self) -> Option<&Device> {
        self.found
            .get(&Finder::Cable)
            .or(self.served.as_ref().map(|served| &served.device))
            .or_else(|| self.found.values().next())
    }
}

/// The connected devices in the order they came, each with the channel that reaches its device task.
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
            .filter_map(|entry| entry.shown().cloned())
            .collect()
    }

    pub(crate) fn find(&self, uuid: [u8; 6]) -> Option<Device> {
        let entries = self.0.lock();
        let entry = entries.iter().find(|entry| entry.uuid == uuid)?;
        entry.shown().cloned()
    }

    /// The channel to a device's task, if the device is listed. It is closed for a device without
    /// one.
    pub(crate) fn task_sender(&self, uuid: [u8; 6]) -> Option<mpsc::Sender<DeviceTaskMessage>> {
        let entries = self.0.lock();
        let entry = entries.iter().find(|entry| entry.uuid == uuid)?;
        Some(match &entry.served {
            Some(served) => served.commands.clone(),
            None => mpsc::channel(1).0,
        })
    }

    /// A handler serves `device` from now on.
    pub(crate) fn serve(&self, device: Device, commands: mpsc::Sender<DeviceTaskMessage>) {
        self.add(device.uuid, |entry| {
            entry.served = Some(Served { device, commands });
        });
    }

    /// Replaces what the handler of `device` says about it.
    pub(crate) fn update(&self, device: Device) {
        let mut entries = self.0.lock();
        let served = entries
            .iter_mut()
            .find(|entry| entry.uuid == device.uuid)
            .and_then(|entry| entry.served.as_mut());
        let Some(served) = served else {
            tracing::warn!("Update for device {:02x?}, which isn't served", device.uuid);
            return;
        };
        served.device = device;
    }

    /// The handler of a device ended.
    pub(crate) fn release(&self, uuid: [u8; 6]) {
        self.take_back(uuid, |entry| entry.served.take().is_some());
    }

    /// `finder` sees `device`, which has no handler.
    pub(crate) fn add_found(&self, finder: Finder, device: Device) {
        self.add(device.uuid, |entry| {
            entry.found.insert(finder, device);
        });
    }

    /// `finder` doesn't see the device any more.
    pub(crate) fn remove_found(&self, finder: &Finder, uuid: [u8; 6]) {
        self.take_back(uuid, |entry| entry.found.remove(finder).is_some());
    }

    fn add(&self, uuid: [u8; 6], add: impl FnOnce(&mut Entry)) {
        let mut entries = self.0.lock();
        if let Some(entry) = entries.iter_mut().find(|entry| entry.uuid == uuid) {
            add(entry);
            return;
        }
        let mut entry = Entry {
            uuid,
            served: None,
            found: BTreeMap::new(),
        };
        add(&mut entry);
        entries.push(entry);
    }

    /// Removes a part of a device's entry, and the entry when nobody knows the device any more.
    fn take_back(&self, uuid: [u8; 6], remove: impl FnOnce(&mut Entry) -> bool) {
        let mut entries = self.0.lock();
        let entry = entries.iter_mut().find(|entry| entry.uuid == uuid);
        if !entry.is_some_and(remove) {
            tracing::warn!("Device {uuid:02x?} left, but was not in the device list");
            return;
        }
        entries.retain(|entry| entry.shown().is_some());
    }

    pub(crate) fn rename(&self, uuid: [u8; 6], name: &str) {
        let mut entries = self.0.lock();
        let Some(entry) = entries.iter_mut().find(|entry| entry.uuid == uuid) else {
            return;
        };
        let served = entry.served.iter_mut().map(|served| &mut served.device);
        for device in served.chain(entry.found.values_mut()) {
            device.name = Device::name_bytes(name);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use odyssey_hub_common::device::{DeviceGate, DfuMode, EventsTransport, Transport};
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

    fn commands() -> mpsc::Sender<DeviceTaskMessage> {
        mpsc::channel(1).0
    }

    #[test]
    fn commands_reach_the_handler_also_while_its_unit_is_in_the_bootloader() {
        let list = DeviceList::default();
        let (commands, mut received) = mpsc::channel(1);
        list.serve(device(1), commands);
        list.add_found(Finder::Cable, device(1));

        let sender = list.task_sender(device(1).uuid).expect("it is listed");
        sender
            .try_send(DeviceTaskMessage::RemoveControlDevice)
            .unwrap();
        received.try_recv().expect("the message was forwarded");
    }

    #[test]
    fn a_unit_without_a_handler_is_listed_with_a_closed_channel() {
        let list = DeviceList::default();
        list.add_found(Finder::Cable, device(2));

        let sender = list.task_sender(device(2).uuid).expect("it is listed");
        assert!(sender.is_closed());
    }

    #[test]
    fn a_change_only_touches_the_unit_it_is_about() {
        let list = DeviceList::default();
        list.serve(device(2), commands());
        list.serve(device(1), commands());
        list.serve(device(3), commands());

        let mut changed = device(1);
        changed.firmware_version = [1, 2, 3];
        list.update(changed.clone());
        list.update(device(9));
        list.release(device(2).uuid);
        list.release(device(9).uuid);

        assert_eq!(list.snapshot(), [changed, device(3)]);
    }

    /// What every party that can know a unit says about it. The one that is shown comes first.
    #[derive(Clone, Copy, PartialEq)]
    enum Party {
        Cable,
        Handler,
        RefusedCable,
        Dongle,
        OtherDongle,
        SystemBluetooth,
    }

    impl Party {
        const ALL: [Self; 6] = [
            Self::Cable,
            Self::Handler,
            Self::RefusedCable,
            Self::Dongle,
            Self::OtherDongle,
            Self::SystemBluetooth,
        ];

        fn device(self) -> Device {
            let mut device = device(1);
            device.name = Device::name_bytes(&(self as u8).to_string());
            device
        }

        fn finder(self) -> Option<Finder> {
            Some(match self {
                Self::Cable => Finder::Cable,
                Self::Handler => return None,
                Self::RefusedCable => Finder::RefusedCable,
                Self::Dongle => Finder::Dongle("1".to_owned()),
                Self::OtherDongle => Finder::Dongle("2".to_owned()),
                Self::SystemBluetooth => Finder::SystemBluetooth,
            })
        }
    }

    /// The parties come and go on their own, so any order can happen.
    #[test]
    fn the_shown_unit_never_depends_on_the_order_of_the_reports() {
        const STEPS: u32 = 6;
        let parties = Party::ALL.len();
        for order in 0..parties.pow(STEPS) {
            let list = DeviceList::default();
            let mut present = [false; Party::ALL.len()];
            for step in 0..STEPS {
                let index = order / parties.pow(step) % parties;
                let party = Party::ALL[index];
                present[index] = !present[index];
                match (party.finder(), present[index]) {
                    (None, true) => list.serve(party.device(), commands()),
                    (None, false) => list.release(party.device().uuid),
                    (Some(finder), true) => list.add_found(finder, party.device()),
                    (Some(finder), false) => list.remove_found(&finder, party.device().uuid),
                }
                let first = present.iter().position(|present| *present);
                let shown = first.map(|index| Party::ALL[index].device());
                assert_eq!(list.snapshot(), Vec::from_iter(shown), "{order} {step}");
            }
        }
    }

    #[test]
    fn rename_truncates_to_the_name_buffer() {
        let list = DeviceList::default();
        list.serve(device(1), commands());

        list.rename([0, 0, 0, 0, 0, 1], &"n".repeat(40));

        let renamed = list.find([0, 0, 0, 0, 0, 1]).expect("device is listed");
        assert_eq!(renamed.name(), "n".repeat(32));
    }
}
