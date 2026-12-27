//! Units reached over the host's own Bluetooth adapter (Linux): bonded to it, in reach, and
//! not already served through a cable or a dongle.
//!
//! One radio serves a unit at a time. USB wins, then a dongle, then this adapter: a unit
//! with a handler is left alone, and the unit accepts a single BLE link, so the adapter
//! cannot hold a second one next to a dongle's.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use eros::Context as _;
use odyssey_hub_common::device::{Device, DeviceGate, DfuMode, EventsTransport, Transport};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::v1::{Capabilities, Prop, PropId};
use odyssey_usb::device::{VmConnectionInfo, VmDevice};
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::device_tasks::connection::{
    Connection, Unserved, classify, firmware_identity, schema_gate, unserved_radio_device,
};
use crate::device_tasks::context::{
    DeviceAddress, DeviceHandles, DeviceTaskContext, RunningDevice,
};
use crate::device_tasks::handler::{DeviceConnections, DeviceHandler, DeviceHandlerInit};
use crate::device_tasks::messages::{DeviceChannels, DeviceTaskMessage, Message};
use crate::device_tasks::native_ble::BondedUnits;
use crate::device_tasks::netcore_probe::spawn_packet_probes;
use crate::device_tasks::transport_selection::TransportSelection;

/// Capacity of a handler's control channel.
const HANDLER_CHANNEL_CAPACITY: usize = 32;

/// How long a unit is left alone after its link ends or fails to open, so a unit that
/// advertises but refuses the link is not retried on every scan.
const RELINK_BACKOFF: Duration = Duration::from_secs(10);

/// Units listed without a handler, by BLE address. Shared with the link tasks that list them.
type UnservedUnits = Arc<Mutex<HashMap<DeviceAddress, Device>>>;

/// Asks for scans of the system adapter, which run in a task of their own. `BlueZ` can take
/// seconds to answer, and the USB scan must not wait for it.
pub(super) struct SystemBluetooth {
    /// Holds one request, so requests made during a scan lead to one more scan. The task ends
    /// when this is dropped.
    requests: mpsc::Sender<()>,
}

impl SystemBluetooth {
    /// Nothing is asked of `BlueZ` before the first request.
    pub(super) fn spawn(context: DeviceTaskContext, device_handles: DeviceHandles) -> Self {
        let mut units = SystemBluetoothUnits {
            context,
            device_handles,
            bonded: None,
            links: HashMap::new(),
            unserved: UnservedUnits::default(),
        };
        let (requests, mut requested) = mpsc::channel(1);
        tokio::spawn(async move {
            while requested.recv().await.is_some() {
                units.scan().await;
            }
        });
        Self { requests }
    }

    /// Its first scan never ends.
    #[cfg(all(test, feature = "sim"))]
    pub(super) fn hanging() -> Self {
        let (requests, mut requested) = mpsc::channel(1);
        tokio::spawn(async move {
            requested.recv().await;
            std::future::pending::<()>().await;
        });
        Self { requests }
    }

    /// Never waits.
    pub(super) fn request_scan(&self) {
        // When the channel is full, a scan is already due.
        let _ = self.requests.try_send(());
    }
}

/// What the task remembers between scans.
struct SystemBluetoothUnits {
    context: DeviceTaskContext,
    device_handles: DeviceHandles,
    /// `None` until `BlueZ` answered, and again after it stopped answering.
    bonded: Option<BondedUnits>,
    /// One task per unit that has, or is opening, a link. A unit stays here through its
    /// back-off, which is what stops a second link to it from being opened.
    links: HashMap<DeviceAddress, tokio::task::JoinHandle<()>>,
    /// Units in reach that answered but are not served. They are not linked again while in
    /// reach, and leave the device list once they are out of it.
    unserved: UnservedUnits,
}

impl SystemBluetoothUnits {
    /// Opens a link to every bonded unit that is in reach and has no handler, and lets each
    /// link's own task register it. Never waits for a link, so one unit can't hold up another.
    async fn scan(&mut self) {
        self.links.retain(|_, task| !task.is_finished());
        if self.bonded.is_none() {
            match BondedUnits::connect().await {
                Ok(bonded) => self.bonded = Some(bonded),
                Err(e) => {
                    debug!("System Bluetooth unavailable: {e}");
                    return;
                }
            }
        }
        let Some(bonded) = self.bonded.as_mut() else {
            return;
        };
        let in_reach = match bonded.in_reach().await {
            Ok(units) => units,
            Err(e) => {
                debug!("Listing bonded Bluetooth units failed: {e}");
                self.bonded = None;
                return;
            }
        };
        let departed: Vec<Device> = {
            let mut unserved = self.unserved.lock();
            let gone: Vec<DeviceAddress> = unserved
                .keys()
                .filter(|address| !in_reach.contains(address))
                .copied()
                .collect();
            gone.iter()
                .filter_map(|address| unserved.remove(address))
                .collect()
        };
        for device in departed {
            self.context.send_message(Message::Disconnect(device)).await;
        }
        for address in in_reach {
            let listed = self.unserved.lock().contains_key(&address);
            if self.links.contains_key(&address)
                || listed
                || handler_running(&self.device_handles, address).await
            {
                continue;
            }
            info!("Bonded unit {address:02x?} is in reach of the system adapter");
            self.links.insert(
                address,
                tokio::spawn(serve_unit(
                    address,
                    self.context.clone(),
                    Arc::clone(&self.device_handles),
                    Arc::clone(&self.unserved),
                )),
            );
        }
    }
}

/// A unit's BLE address is its uuid made static random, so a handler whose uuid maps to
/// that address serves the unit.
async fn handler_running(handles: &DeviceHandles, address: DeviceAddress) -> bool {
    handles.lock().await.iter().any(|(uuid, device)| {
        odyssey_protocol::control::ble_address(*uuid) == address && !device.task.is_finished()
    })
}

/// What a registered link needs to be watched until it ends.
struct Registered {
    vm_device: VmDevice,
    commands: mpsc::Sender<DeviceTaskMessage>,
}

/// How opening a unit's link ended.
enum Outcome {
    Linked(Registered),
    /// A handler already serves the unit.
    ServedElsewhere,
    /// The unit answered but is not served; it is in the device list as it is.
    Listed,
}

/// Opens, registers and watches one unit's link, then waits out the back-off.
async fn serve_unit(
    address: DeviceAddress,
    context: DeviceTaskContext,
    handles: DeviceHandles,
    unserved: UnservedUnits,
) {
    match register(address, &context, &handles, &unserved).await {
        Ok(Outcome::Linked(Registered {
            vm_device,
            commands,
        })) => {
            tokio::select! {
                () = vm_device.closed() => {
                    info!("System Bluetooth link to {address:02x?} closed");
                    // The handler took no owner for this link, so any owner detaches it.
                    let _ = commands
                        .send(DeviceTaskMessage::RemoveEventsDevice(Arc::new(())))
                        .await;
                }
                () = commands.closed() => {}
            }
        }
        Ok(Outcome::ServedElsewhere) => {
            debug!("{address:02x?} is served by another link, leaving it");
        }
        Ok(Outcome::Listed) => {}
        Err(e) => warn!("System Bluetooth link to {address:02x?} failed: {e}"),
    }
    tokio::time::sleep(RELINK_BACKOFF).await;
}

/// Connects to the unit and gives it a handler whose events device is the new link, or lists it
/// when its gate says it cannot be served.
///
/// A handler that already serves the unit (its uuid can differ from the address it advertises
/// with) is left alone and the link is dropped.
async fn register(
    address: DeviceAddress,
    context: &DeviceTaskContext,
    handles: &DeviceHandles,
    unserved: &UnservedUnits,
) -> eros::Result<Outcome> {
    let connected = classify(VmConnectionInfo::Bluetooth(address).open(None).await)
        .context("Opening the L2CAP channels failed")?;
    let (vm_device, hello) = match connected {
        Connection::Ready { device, hello } => (device, hello),
        Connection::Unserved(kind, _) => {
            list_unserved(address, kind, context, unserved).await;
            return Ok(Outcome::Listed);
        }
    };
    let selection = TransportSelection::for_hello(&hello);
    // Firmware that picks its own transport shares one set of streams between its links, so
    // only the older firmware has leftovers from a previous session to clear.
    let update_only = !hello.protocol_compatibility().is_eq();
    if !update_only && selection == TransportSelection::Manual {
        vm_device
            .clear_all_streams()
            .await
            .context("Clearing the streams of a previous session failed")?;
    }

    let uuid = hello.serial;
    let name = device_name(&vm_device, address, context).await;

    let gate = if update_only {
        DeviceGate::UpdateRequired
    } else {
        schema_gate(uuid, &hello)
    };
    let streams = !update_only && gate != DeviceGate::SchemaMismatch;
    let packet_control = !update_only && hello.capabilities.contains(Capabilities::DEVICE_CONTROL);
    let netcore_version = FirmwareVersion::from(hello.netcore_version);
    let availability = crate::device_tasks::availability::for_link(&vm_device, &hello).await;
    // No `Transport` value names the system adapter: the units' OTA and device-list
    // handling for a Bluetooth-only unit keys on `UsbMux`.
    let device = Device {
        uuid,
        transport: Transport::UsbMux,
        control: packet_control,
        dfu: DfuMode::None,
        auto_transport: selection == TransportSelection::Automatic,
        gate,
        firmware_identity: firmware_identity(&hello).unwrap_or_default(),
        firmware_version: hello.firmware_version.core(),
        events_transport: EventsTransport::Bluetooth,
        events_connected: streams,
        product_id: hello.product_id,
        name,
        netcore_known: netcore_version.known().is_some(),
        netcore_version,
        bootloader_version: hello.bootloader_version.into(),
        availability,
    };

    let (commands, control_rx) = mpsc::channel(HANDLER_CHANNEL_CAPACITY);
    let mut running = handles.lock().await;
    if running
        .get(&uuid)
        .is_some_and(|existing| !existing.task.is_finished())
    {
        return Ok(Outcome::ServedElsewhere);
    }
    let cable_in_use = Arc::default();
    let task = DeviceHandler::spawn(DeviceHandlerInit {
        connections: DeviceConnections {
            // The link is both: control frames ride the packet link for units that carry them.
            control_device: packet_control.then(|| vm_device.clone()),
            events_device: Some(vm_device.clone()),
        },
        device: device.clone(),
        control_rx,
        context: context.clone(),
        hub_device: None,
        self_tx: commands.downgrade(),
        cable_in_use: Arc::clone(&cable_in_use),
    });
    running.insert(
        uuid,
        RunningDevice {
            commands: commands.clone(),
            task,
            cable_in_use,
        },
    );
    drop(running);
    context
        .send_message(Message::Connect(
            device,
            DeviceChannels {
                commands: Some(commands.clone()),
            },
        ))
        .await;
    // No cable, so the net core and the bootloader can only be read over this link.
    if !update_only {
        spawn_packet_probes(&commands.downgrade(), &vm_device);
    }
    Ok(Outcome::Linked(Registered {
        vm_device,
        commands,
    }))
}

/// Lists a unit that answered but is not served. Without a `Hello` its BLE address is the only
/// identity it offers.
async fn list_unserved(
    address: DeviceAddress,
    kind: Unserved,
    context: &DeviceTaskContext,
    unserved: &UnservedUnits,
) {
    warn!("System Bluetooth unit {address:02x?} is {kind:?}; listing it without control");
    let remembered = context
        .bond_names
        .lock()
        .await
        .get(&address)
        .cloned()
        .unwrap_or_default();
    let device = unserved_radio_device(address, Device::name_bytes(&remembered), kind);
    unserved.lock().insert(address, device.clone());
    context
        .send_message(Message::Connect(device, DeviceChannels { commands: None }))
        .await;
}

/// The name the unit reports, else the one remembered for its address.
async fn device_name(
    vm_device: &VmDevice,
    address: DeviceAddress,
    context: &DeviceTaskContext,
) -> [u8; 33] {
    if let Ok(Prop::Name(name)) = vm_device.read_prop(PropId::Name).await
        && !name.is_empty()
    {
        let name = name.to_string();
        context
            .bond_names
            .lock()
            .await
            .insert(address, name.clone());
        return Device::name_bytes(&name);
    }
    let remembered = context
        .bond_names
        .lock()
        .await
        .get(&address)
        .cloned()
        .unwrap_or_default();
    Device::name_bytes(&remembered)
}
