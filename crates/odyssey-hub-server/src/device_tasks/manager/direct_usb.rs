//! Units plugged in over USB (as opposed to reached through a dongle): probe, connect,
//! hand to a [`DeviceHandler`], and tell it when the cable goes away.

use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ProductId;
use odyssey_protocol::v1::{Hello, Prop, PropId, TransportMode};
use odyssey_usb::device::{VmConnectionInfo, VmDevice};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::{PresentUsbDevices, UsbDeviceManager, read_firmware_identity, usb_id, warn_if_slow};
use crate::device_tasks::connection::{
    Connection, Unserved, classify, firmware_identity, schema_gate,
};
use crate::device_tasks::context::{DeviceAddress, RunningDevice};
use crate::device_tasks::handler::{DeviceConnections, DeviceHandler, DeviceHandlerInit};
use crate::device_tasks::messages::{DeviceChannels, DeviceTaskMessage, Message};
use crate::device_tasks::netcore_probe::{ProbeLink, spawn_bootloader_probe, spawn_netcore_probe};
use crate::device_tasks::transport_selection::TransportSelection;
use crate::device_tasks::usb_probe::read_transport_mode;
use crate::firmware::DFU_CLASS;

/// Capacity of a handler's control channel.
const HANDLER_CHANNEL_CAPACITY: usize = 32;

/// Discovery metadata independent of the USB enumerator.
pub(super) struct DirectUsbMetadata {
    pub(super) product_id: u16,
    pub(super) product_name: String,
    pub(super) dfu: bool,
}

impl DirectUsbMetadata {
    fn from_usb(info: &nusb::DeviceInfo) -> Self {
        Self {
            product_id: info.product_id(),
            product_name: info.product_string().unwrap_or_default().to_owned(),
            dfu: info
                .interfaces()
                .any(|interface| interface.class() == DFU_CLASS),
        }
    }
}

/// A unit that answered `Hello` on its USB interface, with what it reported.
pub(super) struct ProbedUsbDevice {
    uuid: DeviceAddress,
    name: Option<[u8; 33]>,
    hello: Hello,
    firmware_identity: Option<FirmwareVersion>,
    transport_mode: TransportMode,
    transport_selection: TransportSelection,
    dfu: bool,
    availability: odyssey_hub_common::device::DeviceAvailability,
    vm_device: VmDevice,
}

impl ProbedUsbDevice {
    /// Reads what the hub shows about a unit it can serve.
    pub(super) async fn read(
        vm_device: VmDevice,
        hello: Hello,
        dfu: bool,
        descriptor_identity: Option<FirmwareVersion>,
    ) -> Self {
        // The Hello carries the serial, which is the unit's uuid.
        let uuid = hello.serial;
        info!(
            "Device {uuid:02x?} firmware version: {}",
            hello.firmware_version
        );
        let firmware_identity = firmware_identity(&hello).or(descriptor_identity);
        let transport_selection = TransportSelection::for_hello(&hello);
        let transport_mode = read_transport_mode(&vm_device, uuid).await;
        let availability = crate::device_tasks::availability::for_link(&vm_device, &hello).await;
        let name = match vm_device.read_prop(PropId::Name).await {
            Ok(Prop::Name(name)) => Some(Device::name_bytes(name.as_str())),
            _ => None,
        };
        Self {
            uuid,
            name,
            hello,
            firmware_identity,
            transport_mode,
            transport_selection,
            dfu,
            availability,
            vm_device,
        }
    }

    /// Whether the unit streams over USB. Firmware that picks its own transport streams over
    /// USB whenever a host has the cable configured, which the probe itself proves.
    fn streams_over_usb(&self) -> bool {
        self.transport_selection == TransportSelection::Automatic
            || self.transport_mode == TransportMode::Usb
    }
}

/// What opening a USB device showed. Its probe only reports it, and the manager acts on it.
pub(super) enum Probed {
    Unit {
        metadata: DirectUsbMetadata,
        unit: Box<ProbedUsbDevice>,
    },
    /// A unit that answered but is not served.
    Unserved {
        info: nusb::DeviceInfo,
        unserved: Unserved,
        hello: Option<Box<Hello>>,
        descriptor_identity: Option<FirmwareVersion>,
    },
    Unconnectable {
        info: nusb::DeviceInfo,
        error: odyssey_usb::Error,
    },
    MarkerControlBoard {
        info: nusb::DeviceInfo,
        firmware_identity: Option<FirmwareVersion>,
    },
}

/// Connects and reads the transport mode. The connection is kept for the unit's handler.
async fn probe_unit(info: nusb::DeviceInfo) -> Probed {
    let descriptor_identity = read_firmware_identity(&info).await;
    let connected = VmConnectionInfo::DirectUsb(info.clone()).open(None).await;
    match classify(connected) {
        Ok(Connection::Ready { device, hello }) => {
            let metadata = DirectUsbMetadata::from_usb(&info);
            let unit =
                ProbedUsbDevice::read(device, *hello, metadata.dfu, descriptor_identity).await;
            Probed::Unit {
                metadata,
                unit: Box::new(unit),
            }
        }
        Ok(Connection::Unserved(unserved, hello)) => Probed::Unserved {
            info,
            unserved,
            hello,
            descriptor_identity,
        },
        Err(error) => Probed::Unconnectable { info, error },
    }
}

/// What a probe reports about a unit that answers.
#[cfg(all(test, feature = "sim", target_os = "linux"))]
pub(super) async fn probe_session(
    session: odyssey_usb::Result<odyssey_usb::device::Session>,
) -> Probed {
    let Ok(Connection::Ready { device, hello }) = classify(session) else {
        panic!("the unit answers");
    };
    Probed::Unit {
        metadata: DirectUsbMetadata {
            product_id: hello.product_id,
            product_name: "Odyssey".to_owned(),
            dfu: false,
        },
        unit: Box::new(ProbedUsbDevice::read(device, *hello, false, None).await),
    }
}

/// How an already-running handler relates to a unit that was just found on USB.
enum ExistingHandler {
    None,
    /// Created for a direct-USB connection. Its control device is already embedded.
    DirectUsb(mpsc::Sender<DeviceTaskMessage>),
    /// Created for a BLE-mux connection. It can take the USB control device.
    BleMux(mpsc::Sender<DeviceTaskMessage>),
}

impl UsbDeviceManager {
    /// Starts opening a unit unless it is served or listed. Returns whether it was just plugged in.
    pub(super) async fn on_direct_usb_device(
        &mut self,
        dev_info: &nusb::DeviceInfo,
        product_id: ProductId,
        present: &mut PresentUsbDevices,
    ) -> bool {
        let direct_usb_id = usb_id(dev_info);
        present.direct_usb_ids.insert(direct_usb_id.clone());
        debug!("Found direct USB device {product_id:?}, checking if already connected");
        if self.handler_holds_usb(&direct_usb_id).await {
            return false;
        }

        if self.dfu_devices.contains_key(&direct_usb_id) {
            // Listed for update already; the probe would only reopen the unit.
            present.dfu_ids.insert(direct_usb_id);
            return false;
        }

        let name = format!("USB device {direct_usb_id}");
        let info = dev_info.clone();
        self.probes.start(&direct_usb_id, async move {
            warn_if_slow(&name, probe_unit(info)).await
        })
    }

    /// Registers what a probe found on a USB device that is still there.
    pub(super) async fn on_probed(&mut self, usb_id: String, probed: Probed) {
        match probed {
            Probed::Unit { metadata, unit } => {
                self.register_direct_usb(usb_id, metadata, *unit).await;
            }
            Probed::Unserved {
                info,
                unserved,
                hello,
                descriptor_identity,
            } => {
                let Some(uuid) = hello
                    .as_ref()
                    .map(|h| h.serial)
                    .or_else(|| self.bootloader_uuid(&info))
                else {
                    warn!("USB device {usb_id} is {unserved:?} but has no usable serial");
                    return;
                };
                let entry = unserved_usb_device(
                    &DirectUsbMetadata::from_usb(&info),
                    uuid,
                    descriptor_identity,
                    unserved,
                    hello.as_deref(),
                );
                self.register_unserved(usb_id, entry).await;
            }
            Probed::Unconnectable { info, error } => {
                self.on_unconnectable_usb_device(&info, &usb_id, &error)
                    .await;
            }
            Probed::MarkerControlBoard {
                info,
                firmware_identity,
            } => {
                self.on_marker_control_board_read(&info, &usb_id, firmware_identity)
                    .await;
            }
        }
    }

    /// True while a running handler owns this USB device's connection. Probing it then
    /// can only fail with EBUSY (which nusb logs as an error), and a successful probe
    /// would be dropped by `hand_to_existing_handler` anyway.
    async fn handler_holds_usb(&self, direct_usb_id: &str) -> bool {
        let Some(&uuid) = self.direct_usb_id_to_uuid.get(direct_usb_id) else {
            return false;
        };
        let running = self
            .device_handles
            .lock()
            .await
            .get(&uuid)
            .is_some_and(|device| !device.task.is_finished());
        running
            && self
                .context
                .direct_usb_handler_uuids
                .lock()
                .await
                .contains(&uuid)
    }

    #[cfg(feature = "sim")]
    pub(super) async fn on_simulated_unit(
        &mut self,
        session: odyssey_usb::Result<odyssey_usb::device::Session>,
        id: String,
    ) {
        let (connection, hello) = match classify(session) {
            Ok(Connection::Ready { device, hello }) => (device, hello),
            Ok(Connection::Unserved(unserved, _)) => {
                warn!("Simulated unit {id} is {unserved:?}; not listing it");
                return;
            }
            Err(error) => {
                warn!("Could not connect simulated unit {id}: {error}");
                return;
            }
        };
        let Some(product_id) = ProductId::from_u16(hello.product_id) else {
            return;
        };
        let probed = ProbedUsbDevice::read(connection, *hello, false, None).await;
        self.register_direct_usb(
            id,
            DirectUsbMetadata {
                product_id: product_id as u16,
                product_name: "Odyssey Simulator".to_owned(),
                dfu: false,
            },
            probed,
        )
        .await;
    }

    async fn register_direct_usb(
        &mut self,
        direct_usb_id: String,
        metadata: DirectUsbMetadata,
        probed: ProbedUsbDevice,
    ) {
        let uuid = probed.uuid;
        let pid = metadata.product_id;
        let replace_control = self.direct_usb_id_to_uuid.get(&direct_usb_id) != Some(&uuid);
        self.direct_usb_id_to_uuid.insert(direct_usb_id, uuid);
        self.last_uuid_by_pid.insert(pid, uuid);

        if self
            .hand_to_existing_handler(&probed, replace_control)
            .await
        {
            // Dropping `probed` closes the connection that was only opened to find that out.
            return;
        }

        // No handler yet, or a BLE-mux handler is being replaced. The probe's connection
        // is reused.
        info!("Connecting new USB device with UUID {uuid:02x?}, PID: 0x{pid:04x}");
        self.spawn_direct_usb_handler(&metadata, probed).await;
    }

    /// Lists a unit the hub does not serve, for the update its gate calls for: no handler, no
    /// control, no streams, and nothing is sent to it.
    async fn register_unserved(&mut self, direct_usb_id: String, entry: Device) {
        let uuid = entry.uuid;
        self.last_uuid_by_pid.insert(entry.product_id, uuid);
        warn!(
            "Device {uuid:02x?} is {:?}; listing it without control",
            entry.gate
        );
        self.dfu_devices.insert(direct_usb_id, entry.clone());
        self.context
            .send_message(Message::Connect(entry, DeviceChannels { commands: None }))
            .await;
    }

    /// Hands the USB control device to a handler that already exists for the unit, if it can
    /// use it. Returns `true` when a handler exists (so the caller must not create another).
    async fn hand_to_existing_handler(
        &self,
        probed: &ProbedUsbDevice,
        replace_control: bool,
    ) -> bool {
        let uuid = probed.uuid;
        match self.existing_handler(uuid).await {
            ExistingHandler::None => {
                info!("Device {uuid:02x?} not in handles, will connect");
                false
            }
            ExistingHandler::DirectUsb(_) if !replace_control => {
                // Sending AddControlDevice to an established direct-USB handler on every
                // scan would re-read the transport mode on stale VmDevice instances and
                // corrupt the handler's state.
                info!(
                    "Device {uuid:02x?} already has direct-USB handler, skipping AddControlDevice"
                );
                true
            }
            ExistingHandler::BleMux(commands) | ExistingHandler::DirectUsb(commands) => {
                // A BLE-mux handler, or a direct-USB one being replaced, takes the USB control.
                info!(
                    "Device {uuid:02x?} has BLE-mux handler, sending AddControlDevice to merge USB control"
                );
                let result = commands
                    .send(DeviceTaskMessage::AddControlDevice {
                        device: probed.vm_device.clone(),
                        dfu: probed.dfu,
                        transport_selection: probed.transport_selection,
                    })
                    .await;
                if result.is_ok() {
                    self.context
                        .direct_usb_handler_uuids
                        .lock()
                        .await
                        .insert(uuid);
                }
                spawn_netcore_probe(
                    ProbeLink::Control(probed.vm_device.clone()),
                    commands.clone(),
                );
                spawn_bootloader_probe(ProbeLink::Control(probed.vm_device.clone()), commands);
                info!("AddControlDevice message sent for {uuid:02x?}, result: {result:?}");
                true
            }
        }
    }

    async fn existing_handler(&self, uuid: DeviceAddress) -> ExistingHandler {
        let mut handles = self.device_handles.lock().await;
        info!(
            "Checking if device {uuid:02x?} is already connected (current handles: {})",
            handles.len()
        );

        // SetTransportMode ends its handler at once, which can leave a finished entry
        // in device_handles. Without evicting it the next scan would never reconnect
        // the device.
        if handles
            .get(&uuid)
            .is_some_and(|device| device.task.is_finished())
        {
            info!("Device {uuid:02x?} has a finished handler, evicting stale entry");
            handles.remove(&uuid);
            self.context
                .direct_usb_handler_uuids
                .lock()
                .await
                .remove(&uuid);
        }

        let Some(existing) = handles.get(&uuid) else {
            return ExistingHandler::None;
        };
        let commands = existing.commands.clone();
        drop(handles);
        if self
            .context
            .direct_usb_handler_uuids
            .lock()
            .await
            .contains(&uuid)
        {
            ExistingHandler::DirectUsb(commands)
        } else {
            ExistingHandler::BleMux(commands)
        }
    }

    async fn spawn_direct_usb_handler(
        &self,
        metadata: &DirectUsbMetadata,
        probed: ProbedUsbDevice,
    ) {
        // USB scans and dongle snapshots can discover the same UUID concurrently.
        // Check and install under one lock so neither task replaces a live handler.
        let mut handles = self.device_handles.lock().await;
        if handles
            .get(&probed.uuid)
            .is_some_and(|device| !device.task.is_finished())
        {
            drop(handles);
            self.hand_to_existing_handler(&probed, true).await;
            return;
        }
        let uuid = probed.uuid;
        let device = direct_usb_device(metadata, &probed);
        let (commands, control_rx) = mpsc::channel(HANDLER_CHANNEL_CAPACITY);
        let netcore_probe_link = ProbeLink::Control(probed.vm_device.clone());

        // A unit in USB transport mode streams events over the same connection it is
        // controlled over. In BLE mode only control comes over USB.
        let connections = if probed.streams_over_usb() {
            DeviceConnections {
                control_device: Some(probed.vm_device.clone()),
                events_device: Some(probed.vm_device),
            }
        } else {
            DeviceConnections {
                control_device: Some(probed.vm_device),
                events_device: None,
            }
        };
        let task = DeviceHandler::spawn(DeviceHandlerInit {
            connections,
            device: device.clone(),
            control_rx,
            context: self.context.clone(),
            hub_device: None,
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
            .insert(uuid);
        drop(handles);
        let netcore_probe_commands = commands.clone();

        // The channel always goes to the device list so commands have a live sender.
        // The handler serves those that need events (like Zero) once events are available.
        let channels = DeviceChannels {
            commands: Some(commands),
        };
        self.context
            .send_message(Message::Connect(device, channels))
            .await;

        spawn_netcore_probe(netcore_probe_link.clone(), netcore_probe_commands.clone());
        spawn_bootloader_probe(netcore_probe_link, netcore_probe_commands);
    }

    /// Reconciles direct USB disconnects by opaque `id()`, so a scan does not depend on
    /// re-probing every UUID successfully.
    pub(super) async fn reconcile_direct_usb_disconnects(&mut self, present: &PresentUsbDevices) {
        let missing_ids: Vec<String> = self
            .direct_usb_id_to_uuid
            .keys()
            .filter(|id| !present.direct_usb_ids.contains(*id))
            .cloned()
            .collect();
        if missing_ids.is_empty() {
            return;
        }

        for id in missing_ids {
            let Some(uuid) = self.direct_usb_id_to_uuid.remove(&id) else {
                continue;
            };
            // A unit that re-enumerates (a reboot, a transport switch) shows up
            // at a new address while its old one is still in the map. The
            // handler for that UUID is then the new connection's, so telling it
            // its USB control left would tear it down seconds after it started.
            let reappeared = self
                .direct_usb_id_to_uuid
                .iter()
                .any(|(other, other_uuid)| {
                    *other_uuid == uuid && present.direct_usb_ids.contains(other)
                });
            if reappeared {
                info!(
                    "Direct USB address {} of {:02x?} is gone but the unit is present at another address",
                    id, uuid
                );
                continue;
            }
            let commands = self
                .device_handles
                .lock()
                .await
                .get(&uuid)
                .map(|device| device.commands.clone());
            let Some(commands) = commands else {
                info!(
                    "Direct USB device missing from scan but no active handler: id={} uuid={:02x?}",
                    id, uuid
                );
                continue;
            };
            info!(
                "Direct USB device missing from scan, sending RemoveControlDevice: id={} uuid={:02x?}",
                id, uuid
            );
            let _ = commands.send(DeviceTaskMessage::RemoveControlDevice).await;
        }
    }
}

/// The device-list entry for a unit that is plugged in over USB.
fn direct_usb_device(metadata: &DirectUsbMetadata, probed: &ProbedUsbDevice) -> Device {
    let hello = &probed.hello;
    let in_usb_mode = probed.streams_over_usb();
    let gate = schema_gate(probed.uuid, hello);
    let events = in_usb_mode && gate != DeviceGate::SchemaMismatch;
    Device {
        uuid: probed.uuid,
        transport: Transport::Usb,
        control: true,
        dfu: if metadata.dfu {
            DfuMode::Application
        } else {
            DfuMode::None
        },
        auto_transport: probed.transport_selection == TransportSelection::Automatic,
        gate,
        firmware_version: hello.firmware_version.core(),
        firmware_identity: probed.firmware_identity.unwrap_or_default(),
        events_transport: if in_usb_mode {
            EventsTransport::Wired
        } else {
            EventsTransport::Bluetooth
        },
        events_connected: events,
        product_id: hello.product_id,
        name: probed
            .name
            .unwrap_or_else(|| Device::name_bytes(&metadata.product_name)),
        netcore_known: hello.netcore_version.known().is_some(),
        netcore_version: hello.netcore_version.into(),
        bootloader_version: hello.bootloader_version.into(),
        availability: probed.availability,
    }
}

/// The device-list entry for a unit on a USB cable that the hub does not serve. Only a unit
/// below the floor can be updated, over the DFU runtime interface its application exposes: it
/// takes the detach that starts the update, which is all the host does with it.
fn unserved_usb_device(
    metadata: &DirectUsbMetadata,
    uuid: DeviceAddress,
    descriptor_identity: Option<FirmwareVersion>,
    unserved: Unserved,
    hello: Option<&Hello>,
) -> Device {
    let firmware_identity = hello.and_then(firmware_identity).or(descriptor_identity);
    let netcore_version = hello.map_or_default(|h| FirmwareVersion::from(h.netcore_version));
    Device {
        uuid,
        transport: Transport::Usb,
        control: false,
        dfu: if unserved == Unserved::UpdateRequired && metadata.dfu {
            DfuMode::Application
        } else {
            DfuMode::None
        },
        auto_transport: false,
        availability: odyssey_hub_common::device::DeviceAvailability::default(),
        gate: unserved.gate(),
        firmware_version: firmware_identity
            .and_then(FirmwareVersion::known)
            .map_or([0, 0, 0], |version| version.core),
        firmware_identity: firmware_identity.unwrap_or_default(),
        events_transport: EventsTransport::Bluetooth,
        events_connected: false,
        product_id: metadata.product_id,
        name: Device::name_bytes(&metadata.product_name),
        netcore_known: netcore_version.known().is_some(),
        netcore_version,
        bootloader_version: hello.map_or_default(|h| h.bootloader_version.into()),
    }
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    use std::time::Duration;

    use arc_swap::ArcSwap;
    use arrayvec::ArrayVec;
    use odyssey_sim::{Command, SensorModel, Simulator};
    use tokio::sync::{Mutex, RwLock, broadcast};

    use super::*;
    use crate::device_tasks::context::DeviceTaskContext;

    #[tokio::test]
    async fn simulated_registration_distinguishes_modern_from_reboot_required_cameras() {
        for (model, expected) in [
            (SensorModel::Pag7665qn, ProductId::AtsPro),
            (SensorModel::Paj7025, ProductId::AtsLite),
        ] {
            let simulator = Simulator::with_sensor_model(model);
            simulator
                .handle()
                .execute(Command::UnitUsb { plugged: true })
                .await
                .unwrap();
            let (message_channel, mut messages) = mpsc::channel(16);
            let context = DeviceTaskContext {
                message_channel,
                screen_calibrations: Arc::new(ArcSwap::from_pointee(ArrayVec::default())),
                screen_groups: crate::screen_group_store::ScreenGroupStore::default(),
                device_offsets: Arc::new(Mutex::new(HashMap::default())),
                sight_offsets: Arc::default(),
                zero_bases: Arc::default(),
                replaced_zeros: Arc::default(),
                device_shot_delays: Arc::new(RwLock::new(HashMap::default())),
                shot_delay_watch: Arc::new(RwLock::new(HashMap::default())),
                event_sender: broadcast::channel(16).0,
                direct_usb_handler_uuids: Arc::new(Mutex::new(HashSet::default())),
                bond_names: Arc::new(Mutex::new(HashMap::default())),
                screens_dir: None,
            };
            let mut manager = UsbDeviceManager::new(context);
            tokio::time::timeout(
                Duration::from_secs(5),
                manager.on_simulated_unit(
                    simulator.connect_unit_usb(odyssey_sim::UNIT_UUID).await,
                    "sim:test".to_owned(),
                ),
            )
            .await
            .unwrap();
            let Some(Message::Connect(device, _)) =
                tokio::time::timeout(Duration::from_secs(5), messages.recv())
                    .await
                    .unwrap()
            else {
                panic!("simulated unit must register a connected device");
            };
            assert_eq!(device.product_id, expected as u16, "{model:?}");
            drop(manager);
            simulator.shutdown().await.unwrap();
        }
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;

    const APP_PID: u16 = 0x5211;

    fn metadata() -> DirectUsbMetadata {
        DirectUsbMetadata {
            product_id: APP_PID,
            product_name: "Odyssey".to_owned(),
            dfu: true,
        }
    }

    #[test]
    fn unit_below_the_floor_is_listed_for_usb_dfu_only() {
        let device = unserved_usb_device(
            &metadata(),
            [1, 2, 3, 4, 5, 6],
            None,
            Unserved::UpdateRequired,
            None,
        );
        assert_eq!(device.gate, DeviceGate::UpdateRequired);
        assert_eq!(device.dfu, DfuMode::Application);
        assert!(!device.control);
        assert!(!device.events_connected);
    }

    #[test]
    fn usb_dfu_keeps_the_versions_needed_to_select_an_update() {
        use odyssey_protocol::v1::{Capabilities, DeviceKind};

        let mut hello = Hello::new(
            DeviceKind::Tracker,
            APP_PID,
            [1; 6],
            "0.1.25".parse().unwrap(),
            Capabilities::default(),
            256,
        );
        hello.bootloader_version = "0.0.7".parse().unwrap();
        hello.netcore_version = "0.1.1".parse().unwrap();
        let device = unserved_usb_device(
            &metadata(),
            hello.serial,
            None,
            Unserved::UpdateRequired,
            Some(&hello),
        );
        assert_eq!(device.bootloader_version.known().unwrap().core, [0, 0, 7]);
        assert_eq!(device.netcore_version.known().unwrap().core, [0, 1, 1]);
        assert_eq!(device.firmware_version, [0, 1, 25]);
        assert!(!device.control);
    }

    #[test]
    fn unit_needing_a_newer_desktop_is_listed_without_an_update_action() {
        let device = unserved_usb_device(
            &metadata(),
            [1, 2, 3, 4, 5, 6],
            None,
            Unserved::DesktopUpdateRequired,
            None,
        );
        assert_eq!(device.gate, DeviceGate::DesktopUpdateRequired);
        assert_eq!(device.dfu, DfuMode::None);
        assert!(!device.control);
        assert!(!device.events_connected);
        assert!(!device.auto_transport);
        assert!(!device.netcore_known);
    }
}

#[cfg(all(test, feature = "sim"))]
mod hello_listing_tests {
    use odyssey_protocol::v1::{Capabilities, DeviceKind};

    use super::*;

    fn hello(firmware: &str, schema_hash: [u8; 8]) -> Hello {
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            0x5212,
            [1, 2, 3, 4, 5, 6],
            firmware.parse().expect("valid firmware version"),
            Capabilities::default(),
            512,
        );
        hello.data_schema_hash = schema_hash;
        hello
    }

    fn probed(hello: Hello) -> ProbedUsbDevice {
        let (writer, _sent) = mpsc::channel(1);
        let (_incoming_tx, incoming) = mpsc::channel(1);
        ProbedUsbDevice {
            uuid: hello.serial,
            name: None,
            availability: odyssey_hub_common::device::DeviceAvailability::default(),
            vm_device: VmDevice::from_hello_channels(hello.clone(), writer, incoming),
            hello,
            firmware_identity: None,
            transport_mode: TransportMode::Usb,
            transport_selection: TransportSelection::Manual,
            dfu: true,
        }
    }

    fn metadata() -> DirectUsbMetadata {
        DirectUsbMetadata {
            product_id: 0x5211,
            product_name: "Odyssey".to_owned(),
            dfu: true,
        }
    }

    #[tokio::test]
    async fn usb_lists_component_versions_before_property_reads() {
        let mut hello = hello("2.0.1", odyssey_protocol::DATA_SCHEMA_HASH);
        hello.bootloader_version = "0.0.6".parse().unwrap();
        hello.netcore_version = "0.1.2-dev+g0123456789ab.dirty".parse().unwrap();
        let device = direct_usb_device(&metadata(), &probed(hello));
        assert!(device.netcore_known);
        assert_eq!(
            device.netcore_version.to_string(),
            "0.1.2-dev+g0123456789ab.dirty"
        );
        assert_eq!(device.bootloader_version.to_string(), "0.0.6");
    }

    #[tokio::test]
    async fn hello_fills_in_product_id_firmware_and_control() {
        let device = direct_usb_device(
            &metadata(),
            &probed(hello("2.0.1", odyssey_protocol::DATA_SCHEMA_HASH)),
        );
        assert!(device.control);
        assert!(device.events_connected);
        assert_eq!(device.dfu, DfuMode::Application);
        assert_eq!(device.gate, DeviceGate::None);
        assert_eq!(device.product_id, 0x5212);
        assert_eq!(device.firmware_version, [2, 0, 1]);
    }

    #[tokio::test]
    async fn schema_mismatch_between_release_builds_keeps_control_and_drops_events() {
        let mut peer = hello("2.0.1", [0xAA; 8]);
        peer.extensions.0.clear();
        let device = direct_usb_device(&metadata(), &probed(peer));
        assert_eq!(device.gate, DeviceGate::SchemaMismatch);
        assert!(device.control);
        assert!(!device.events_connected);
    }
}
