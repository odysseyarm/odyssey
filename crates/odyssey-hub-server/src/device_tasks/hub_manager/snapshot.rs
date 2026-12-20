//! Reacting to the dongle's list of connected units: connect to new ones, release gone ones.

use std::collections::HashSet;
use std::sync::Arc;

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::{Hello, Prop, PropId};
use odyssey_usb::device::{VmConnectionInfo, VmDevice};
use tokio::sync::mpsc;

use super::{DeviceSnapshot, HubManager, MAX_HUB_CONNECT_ATTEMPTS, ManagedDevice};
use crate::device_tasks::connection::{
    Connection, Unserved, classify, firmware_identity, schema_gate, unserved_radio_device,
};
use crate::device_tasks::context::{DeviceAddress, RunningDevice};
use crate::device_tasks::handler::{DeviceConnections, DeviceHandler, DeviceHandlerInit};
use crate::device_tasks::messages::{DeviceChannels, DeviceTaskMessage, Message};
use crate::device_tasks::transport_selection::TransportSelection;

/// Capacity of a handler's control channel.
const HANDLER_CHANNEL_CAPACITY: usize = 32;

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
        self.managed_devices
            .retain(|_, device| !device.commands.is_closed());
        self.failed_adds
            .retain(|address, _| new_set.contains(address));
        // Managed devices are keyed by BLE address, device_handles by UUID.
        let existing_set: HashSet<DeviceAddress> = self
            .managed_devices
            .keys()
            .chain(self.listed.keys())
            .copied()
            .collect();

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
        let bonded_devices = self.refresh_bonded_devices().await;
        self.context
            .send_message(Message::DongleUpdate(
                self.dongle.info(self.connected_addresses(), bonded_devices),
            ))
            .await;
    }

    fn failed_attempts(&self, address: DeviceAddress) -> u8 {
        self.failed_adds.get(&address).copied().unwrap_or(0)
    }

    /// Connects to a newly reported unit and gives it a handler, or attaches the dongle's events
    /// to the handler a cable already created for it.
    async fn add_device(&mut self, address: DeviceAddress) {
        let Some((vm_device, hello)) = self.connect_to_device(address).await else {
            return;
        };
        let uuid = hello.serial;
        tracing::info!(
            "BLE device {address:02x?} has UUID {uuid:02x?}, firmware version: {}, protocol: {:?}",
            hello.firmware_version,
            hello.protocol,
        );
        let netcore_version = FirmwareVersion::from(hello.netcore_version);
        let availability = crate::device_tasks::availability::for_link(&vm_device, &hello).await;
        let device = Device {
            uuid,
            transport: Transport::UsbMux,
            control: false,
            dfu: DfuMode::None,
            auto_transport: TransportSelection::for_hello(&hello) == TransportSelection::Automatic,
            gate: if !hello.protocol_compatibility().is_eq()
                || !self.hub.hello().protocol_compatibility().is_eq()
            {
                DeviceGate::UpdateRequired
            } else {
                schema_gate(uuid, &hello)
            },
            firmware_identity: firmware_identity(&hello).unwrap_or_default(),
            firmware_version: hello.firmware_version.core(),
            events_transport: EventsTransport::Bluetooth,
            events_connected: false,
            product_id: hello.product_id,
            name: self.device_name(&vm_device, address).await,
            netcore_known: netcore_version.known().is_some(),
            netcore_version,
            bootloader_version: hello.bootloader_version.into(),
            availability,
        };

        // A unit already connected over USB gets the BLE events merged into its handler.
        let commands = if let Some(commands) = self.existing_handler_commands(uuid).await {
            tracing::info!(
                "Device {uuid:02x?} found in device_handles, merging by adding BLE mux for events"
            );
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
            commands
        } else {
            tracing::info!(
                "Device {uuid:02x?} not found in device_handles, creating new BLE mux handler"
            );
            self.spawn_ble_handler(device, vm_device, address).await
        };
        // Tracked by BLE address so it gets cleaned up when the hub disconnects.
        self.managed_devices
            .insert(address, ManagedDevice { uuid, commands });
    }

    /// Opens a link to the unit and sends `Hello`, whose answer says whether its streams have
    /// to be reset.
    ///
    /// A failure is counted so the retry tick gives up after [`MAX_HUB_CONNECT_ATTEMPTS`]. A
    /// unit that answers but is not served is listed.
    ///
    /// Old firmware keeps a separate set of streams per link, and the ones a previous
    /// session left on this link are stopped before anything else is read. Firmware that
    /// picks its own transport shares one set between USB and BLE, so a reset here would
    /// cut off the reports a plugged-in unit is sending over USB.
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
                && hello.protocol_compatibility().is_eq()
                && self.hub.hello().protocol_compatibility().is_eq()
                && TransportSelection::for_hello(hello) == TransportSelection::Manual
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
        let remembered = self
            .context
            .bond_names
            .lock()
            .await
            .get(&address)
            .cloned()
            .unwrap_or_default();
        let device = unserved_radio_device(address, Device::name_bytes(&remembered), unserved);
        self.listed.insert(address, device.clone());
        self.context
            .send_message(Message::Connect(device, DeviceChannels { commands: None }))
            .await;
    }

    /// Reads the name from the unit and pushes it to the dongle so its bond cache is always
    /// fresh. Falls back to the name remembered for the address.
    async fn device_name(&self, vm_device: &VmDevice, address: DeviceAddress) -> [u8; 33] {
        if let Ok(Prop::Name(name)) = vm_device.read_prop(PropId::Name).await
            && !name.is_empty()
        {
            let name_text = name.to_string();
            self.context
                .bond_names
                .lock()
                .await
                .insert(address, name_text.clone());
            if let Err(e) = self.hub.update_bond_name(address, name).await {
                tracing::warn!("Failed to push name to dongle: {e}");
            }
            return Device::name_bytes(&name_text);
        }
        let remembered = self
            .context
            .bond_names
            .lock()
            .await
            .get(&address)
            .cloned()
            .unwrap_or_default();
        Device::name_bytes(&remembered)
    }

    /// The control channel of the handler already running for `uuid`, after evicting a
    /// finished one.
    async fn existing_handler_commands(
        &self,
        uuid: DeviceAddress,
    ) -> Option<mpsc::Sender<DeviceTaskMessage>> {
        let mut handles = self.device_handles.lock().await;
        tracing::info!(
            "BLE mux device {uuid:02x?} discovered (hub path), checking if already connected. device_handles has {} entries",
            handles.len()
        );

        // SetTransportMode ends its handler at once, which can leave a finished
        // entry in device_handles.
        if handles
            .get(&uuid)
            .is_some_and(|device| device.task.is_finished())
        {
            tracing::info!("BLE: Device {uuid:02x?} has a finished handler, evicting stale entry");
            handles.remove(&uuid);
            self.context
                .direct_usb_handler_uuids
                .lock()
                .await
                .remove(&uuid);
        }
        handles.get(&uuid).map(|device| device.commands.clone())
    }

    /// Creates a handler for a unit that is only reachable over Bluetooth.
    async fn spawn_ble_handler(
        &self,
        device: Device,
        vm_device: VmDevice,
        address: DeviceAddress,
    ) -> mpsc::Sender<DeviceTaskMessage> {
        let uuid = device.uuid;
        let mut handles = self.device_handles.lock().await;
        if let Some(existing) = handles
            .get(&uuid)
            .filter(|device| !device.task.is_finished())
        {
            let commands = existing.commands.clone();
            drop(handles);
            let _ = commands
                .send(DeviceTaskMessage::AddEventsDevice {
                    device: vm_device,
                    hub: self.hub.clone(),
                    address,
                    owner: Arc::clone(&self.events_owner),
                })
                .await;
            return commands;
        }
        let (commands, control_rx) = mpsc::channel(HANDLER_CHANNEL_CAPACITY);

        // Start with no events device and queue AddEventsDevice right after, so BLE-only
        // units take the same handler path as a USB unit that gains BLE. Starting with the
        // events device races: startup reads config before streaming and leaves the
        // vm_device stale.
        let task = DeviceHandler::spawn(DeviceHandlerInit {
            connections: DeviceConnections {
                control_device: None,
                events_device: None,
            },
            device: device.clone(),
            control_rx,
            context: self.context.clone(),
            hub_device: Some((self.hub.clone(), address)),
            self_tx: commands.downgrade(),
        });
        handles.insert(
            uuid,
            RunningDevice {
                commands: commands.clone(),
                task,
            },
        );
        self.context
            .direct_usb_handler_uuids
            .lock()
            .await
            .remove(&uuid);

        // The name is already set in `device`.
        self.context
            .send_message(Message::Connect(
                device,
                DeviceChannels {
                    commands: Some(commands.clone()),
                },
            ))
            .await;
        drop(handles);

        // The handler starts the streams from AddEventsDevice (start_sensor_streams before
        // read_all_config), as on the USB-first path.
        let _ = commands
            .send(DeviceTaskMessage::AddEventsDevice {
                device: vm_device,
                hub: self.hub.clone(),
                address,
                owner: Arc::clone(&self.events_owner),
            })
            .await;
        commands
    }

    /// Releases the units this hub managed that are gone from the snapshot.
    async fn release_departed_devices(&mut self, still_connected: &HashSet<DeviceAddress>) {
        let departed: Vec<DeviceAddress> = self
            .managed_devices
            .keys()
            .copied()
            .filter(|address| !still_connected.contains(address))
            .collect();
        for address in departed {
            let Some(device) = self.managed_devices.remove(&address) else {
                continue;
            };
            let uuid = device.uuid;
            tracing::info!(
                "DevicesSnapshot: BLE device {address:02x?} (UUID {uuid:02x?}) disconnected from hub"
            );

            // Let the handler decide whether to continue (if it has USB control) or exit.
            // It sends Disconnect itself if it has no remaining connections.
            tracing::info!(
                "Sending RemoveEventsDevice to {uuid:02x?} (may still have USB control)"
            );
            let _ = device
                .commands
                .send(DeviceTaskMessage::RemoveEventsDevice(Arc::clone(
                    &self.events_owner,
                )))
                .await;
        }
        let departed_listed: Vec<DeviceAddress> = self
            .listed
            .keys()
            .copied()
            .filter(|address| !still_connected.contains(address))
            .collect();
        for address in departed_listed {
            if let Some(device) = self.listed.remove(&address) {
                self.context.send_message(Message::Disconnect(device)).await;
            }
        }
    }
}
