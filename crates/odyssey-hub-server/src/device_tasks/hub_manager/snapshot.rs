//! Reacting to the dongle's list of connected units: connect to new ones, release gone ones.

use std::collections::HashSet;
use std::sync::Arc;

use odyssey_protocol::v1::Hello;
use odyssey_usb::device::{VmConnectionInfo, VmDevice};
use tracing::Instrument as _;

use super::{DeviceSnapshot, HubManager, HubUnit, MAX_HUB_CONNECT_ATTEMPTS};
use crate::device_tasks::connection::{
    Connection, Unserved, classify, keeps_streams_per_link, radio_device, unserved_radio_device,
};
use crate::device_tasks::context::DeviceAddress;
use crate::device_tasks::handler::DeviceConnections;
use crate::device_tasks::messages::{DeviceTaskMessage, Message};
use crate::log_spans;

impl HubManager {
    /// Brings the managed units in line with a snapshot. On a retry (`is_retry`) units that
    /// already used up their connect attempts are skipped.
    pub(super) async fn on_snapshot(&mut self, snapshot: DeviceSnapshot, is_retry: bool) {
        tracing::info!(
            "Hub received device snapshot with {} devices: {:02x?}",
            snapshot.len(),
            snapshot
        );
        self.last_snapshot = snapshot.clone();
        if !is_retry {
            // A fresh snapshot is a fresh chance for every device.
            self.failed_adds.clear();
        }
        let new_set: HashSet<DeviceAddress> = snapshot.into_iter().collect();
        // A transport switch can end a handler before the dongle reports a new
        // address. A fresh snapshot must be able to attach a replacement handler.
        self.units.retain(|_, unit| !unit.lost_its_handler());
        self.failed_adds
            .retain(|address, _| new_set.contains(address));
        let existing_set: HashSet<DeviceAddress> = self.units.keys().copied().collect();

        let added: Vec<DeviceAddress> = new_set.difference(&existing_set).copied().collect();
        tracing::info!(
            "Device diff - new: {:02x?}, existing: {:02x?}, added: {:02x?}, removed: {:02x?}",
            new_set,
            existing_set,
            added,
            existing_set
                .difference(&new_set)
                .copied()
                .collect::<Vec<_>>()
        );

        // Bond names are refreshed first so new devices pick up the dongle's names.
        if !added.is_empty()
            && let Ok(bonds) = self.hub.list_bonds().await
        {
            self.remember_missing_bond_names(&bonds).await;
        }

        for address in added {
            if is_retry && self.failed_attempts(address) >= MAX_HUB_CONNECT_ATTEMPTS {
                continue;
            }
            tracing::info!("DevicesSnapshot: Adding new device {address:02x?}");
            self.add_device(address).await;
        }
        self.release_departed_devices(&new_set).await;

        // Dongle list subscribers see the changed set of connected devices.
        self.refresh_bonded_devices().await;
        self.context
            .send_message(Message::DongleUpdate(self.dongle_info().await))
            .await;
    }

    fn failed_attempts(&self, address: DeviceAddress) -> u8 {
        self.failed_adds.get(&address).copied().unwrap_or(0)
    }

    /// Connects to a newly reported unit and gives it a handler, or attaches the dongle's events
    /// to the handler a cable already created for it.
    async fn add_device(&mut self, address: DeviceAddress) {
        let Some((vm_device, hello)) = self
            .connect_to_device(address)
            .instrument(log_spans::link(address))
            .await
        else {
            return;
        };
        let uuid = hello.serial;
        tracing::info!(
            "BLE device {address:02x?} has UUID {uuid:02x?}, firmware version: {}, protocol: {:?}",
            hello.firmware_version,
            hello.protocol,
        );
        let name = self.device_name(&vm_device, address).await;
        let availability = crate::device_tasks::availability::for_link(&vm_device, &hello).await;
        let device = radio_device(
            &hello,
            !self.speaks_our_protocol(&hello),
            name,
            availability,
        );

        // The handler gets the link with AddEventsDevice, whether it was just started or a cable
        // created it. Starting with the events device races: startup reads config before
        // streaming and leaves the vm_device stale.
        let connections = DeviceConnections {
            control_device: None,
            events_device: None,
        };
        let hub_device = Some((self.hub.clone(), address));
        let commands = match self
            .device_handles
            .start(&self.context, device, connections, hub_device)
            .await
        {
            Ok(commands) => {
                tracing::info!("Started a handler for {uuid:02x?}");
                commands
            }
            Err(running) => {
                tracing::info!("{uuid:02x?} has a handler, adding BLE mux for events");
                running.commands
            }
        };
        let result = commands
            .send(DeviceTaskMessage::AddEventsDevice {
                device: vm_device,
                hub: self.hub.clone(),
                address,
                owner: Arc::clone(&self.events_owner),
            })
            .await;
        tracing::info!("AddEventsDevice message sent for {uuid:02x?}, result: {result:?}");
        if result.is_err() {
            return;
        }
        self.units
            .insert(address, HubUnit::Served { uuid, commands });
    }

    /// Opens a link to the unit and sends `Hello`, whose answer says whether its streams have
    /// to be reset.
    ///
    /// A failure is counted so the retry tick gives up after [`MAX_HUB_CONNECT_ATTEMPTS`]. A
    /// unit that answers but is not served is listed.
    async fn connect_to_device(
        &mut self,
        address: DeviceAddress,
    ) -> Option<(VmDevice, Box<Hello>)> {
        let route = VmConnectionInfo::ViaMux {
            mux: self.hub.clone(),
            device_addr: address,
        };
        let connected = async {
            let connection = classify(route.open(None).await)?;
            if let Connection::Ready { device, hello } = &connection
                && self.speaks_our_protocol(hello)
                && keeps_streams_per_link(hello)
            {
                device.clear_all_streams().await?;
            }
            Ok::<_, odyssey_usb::Error>(connection)
        };
        match connected.await {
            Ok(Connection::Ready { device, hello }) => {
                self.failed_adds.remove(&address);
                Some((device, hello))
            }
            Ok(Connection::Unserved(unserved, _)) => {
                self.failed_adds.remove(&address);
                self.list_unserved(address, unserved).await;
                None
            }
            Err(e) => {
                let attempts = self.failed_adds.entry(address).or_insert(0);
                *attempts += 1;
                tracing::warn!(
                    "Failed to connect to hub device {address:02x?} during snapshot (attempt {attempts}/{MAX_HUB_CONNECT_ATTEMPTS}): {e}"
                );
                None
            }
        }
    }

    /// Lists a unit the dongle reports that answered but is not served. Without a `Hello` its
    /// BLE address is the only identity it offers.
    async fn list_unserved(&mut self, address: DeviceAddress, unserved: Unserved) {
        tracing::warn!("Dongle unit {address:02x?} is {unserved:?}; listing it without control");
        let name = self.context.remembered_name(address).await;
        let device = unserved_radio_device(address, name, unserved);
        self.units.insert(address, HubUnit::Listed(device.uuid));
        self.context
            .send_message(Message::Found(self.finder(), device))
            .await;
    }

    /// Whether both the unit and the dongle that reaches it can be used as they are.
    fn speaks_our_protocol(&self, hello: &Hello) -> bool {
        hello.protocol_compatibility().is_eq() && self.hub.hello().protocol_compatibility().is_eq()
    }

    /// Reads the name from the unit and pushes it to the dongle so its bond cache is always
    /// fresh. Falls back to the name remembered for the address.
    pub(super) async fn device_name(
        &self,
        vm_device: &VmDevice,
        address: DeviceAddress,
    ) -> [u8; 33] {
        if let Some(name) = self.context.reported_name(vm_device, address).await
            && let Err(e) = self.hub.update_bond_name(address, name).await
        {
            tracing::warn!("Failed to push name to dongle: {e}");
        }
        self.context.remembered_name(address).await
    }

    /// Releases the units that are gone from the snapshot.
    async fn release_departed_devices(&mut self, still_connected: &HashSet<DeviceAddress>) {
        let departed: Vec<_> = self
            .units
            .extract_if(|address, _| !still_connected.contains(address))
            .collect();
        for (address, unit) in departed {
            tracing::info!("DevicesSnapshot: BLE device {address:02x?} disconnected from hub");
            self.release(address, unit).await;
        }
    }
}
