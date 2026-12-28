//! The USB device manager: the scan loop behind `device_tasks`.
//!
//! Each scan gives units plugged in over USB a handler (`direct_usb`), gives each dongle a hub
//! manager, lists units sitting in their bootloader (`bootloader_devices`) and, on Linux, links
//! bonded units in reach of the system Bluetooth adapter (`system_bluetooth`). A device that the
//! system doesn't let it open is listed with the reason (`refused_devices`).
//!
//! It opens no USB device itself. Every device gets a task for that (`probes`), and the manager
//! registers what the task found once it is done.

mod bootloader_devices;
mod direct_usb;
mod probes;
#[cfg(all(test, feature = "sim"))]
mod random_commands;
mod refused_devices;
#[cfg(target_os = "linux")]
mod system_bluetooth;

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU8;
use std::time::Duration;

use futures::{FutureExt as _, StreamExt as _};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::Event;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ProductId;
use odyssey_usb::device::{MuxDevice, Session};
use odyssey_usb::find::{self, Kind, UsbDevice, Watch};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::sleep;
use tracing::{Instrument as _, debug, error, info, trace, warn};

use self::direct_usb::Probed;
use self::probes::Probes;
use self::refused_devices::{Refused, RefusedUnit, open_dongle};
use super::context::{DeviceAddress, DeviceTaskContext, SavedSettings};
use super::device_handles::DeviceHandles;
use super::hub_manager::{HubManager, HubManagerInit, list_unserved_dongle};
use super::messages::{DongleState, Message};
use crate::log_spans;

/// The application version in USB string descriptor 4, `None` when it is missing or
/// is not an Odyssey release version.
async fn read_firmware_identity(info: &nusb::DeviceInfo) -> Option<FirmwareVersion> {
    let device = info.open().await.ok()?;
    let language = device
        .get_string_descriptor_supported_languages(Duration::from_secs(3))
        .await
        .ok()?
        .next()?;
    device
        .get_string_descriptor(NonZeroU8::new(4)?, language, Duration::from_secs(3))
        .await
        .ok()?
        .parse()
        .ok()
}

/// Pause between USB scans. A plug or unplug the OS reports starts a scan at once.
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// How long a USB device may take to connect before the log says so.
const SLOW_CONNECT: Duration = Duration::from_secs(10);

/// Pause before retrying when the USB bus cannot be enumerated at all.
const SCAN_FAILURE_RETRY_DELAY: Duration = Duration::from_secs(5);

/// What a simulator build adds to device discovery.
#[cfg(feature = "sim")]
pub(crate) struct Simulation {
    pub(crate) simulator: Option<odyssey_sim::Simulator>,
    /// False leaves the physical USB bus alone.
    pub(crate) discovery: bool,
}

/// Runs the USB device manager: discovers USB devices, starts a handler task per unit and
/// a hub manager per dongle. Never returns.
pub(crate) async fn device_tasks(
    message_channel: mpsc::Sender<Message>,
    event_sender: broadcast::Sender<Event>,
    saved: SavedSettings,
    #[cfg(feature = "sim")] simulation: Simulation,
) -> ! {
    tracing::info!("device_tasks starting");
    let manager =
        UsbDeviceManager::new(DeviceTaskContext::new(message_channel, event_sender, saved));
    #[cfg(feature = "sim")]
    let manager = manager.with_simulator(simulation);
    manager.run().await
}

/// A dongle's task and the USB device it serves.
struct RunningHub {
    id: nusb::DeviceId,
    task: tokio::task::JoinHandle<()>,
    shutdown: oneshot::Sender<()>,
}

/// What one USB scan found, for deciding afterwards what disappeared.
#[derive(Default)]
struct PresentUsbDevices {
    /// Opaque USB ids of devices that are Odyssey units (connected or not).
    direct_usb_ids: HashSet<String>,
    /// Opaque USB ids of DFU-only peripherals and units sitting in their bootloader.
    dfu_ids: HashSet<String>,
}

/// USB device manager: discovers USB devices, handles hubs, and spawns per-device handlers.
///
/// Every scan it starts a [`HubManager`] for each dongle, creates a handler for each unit
/// plugged in directly, tells handlers when their cable disappears, and surfaces units
/// stuck in the bootloader so they can still be flashed.
struct UsbDeviceManager {
    context: DeviceTaskContext,
    /// Handler tasks by UUID, with the channel that reaches each. Shared with the hub
    /// managers, which add handlers for units reached over Bluetooth.
    device_handles: DeviceHandles,
    hubs: Vec<RunningHub>,
    /// Units and marker control boards that are being opened.
    probes: Probes<Probed>,
    /// UUID by opaque USB device id, once a unit has been probed successfully.
    direct_usb_id_to_uuid: HashMap<String, DeviceAddress>,
    /// The last uuid seen for each product id, which is how a bootloader that
    /// reports a placeholder serial can still be matched to the device that just
    /// detached. See `migration`.
    last_uuid_by_pid: HashMap<u16, DeviceAddress>,
    /// USB ids of DFU-only peripherals and recovery devices, with their device-list entries.
    dfu_devices: HashMap<String, Device>,
    /// Units and marker control boards by USB id that the system doesn't let the hub open.
    refused: HashMap<String, RefusedUnit>,
    /// Devices in the last scan whose list was logged. The timer rescans every
    /// `SCAN_INTERVAL`, so an unchanged list is not logged again.
    logged_device_ids: Vec<nusb::DeviceId>,
    /// Bonded units reached through the system Bluetooth adapter.
    #[cfg(target_os = "linux")]
    system_bluetooth: system_bluetooth::SystemBluetooth,
    #[cfg(feature = "sim")]
    simulated: Option<SimulatedDevices>,
    /// False leaves the physical USB bus alone.
    #[cfg(feature = "sim")]
    discovery: bool,
}

#[cfg(feature = "sim")]
struct SimulatedDevices {
    simulator: odyssey_sim::Simulator,
    changes: tokio::sync::watch::Receiver<odyssey_sim::Snapshot>,
    /// The manager of each plugged dongle, with the plug generation it serves.
    dongles: HashMap<DeviceAddress, (u64, tokio::task::JoinHandle<()>, oneshot::Sender<()>)>,
    /// The plug generation last seen for each plugged unit.
    units: HashMap<DeviceAddress, u64>,
}

/// Whether a simulated device was plugged, unplugged or reset since the scan
/// that recorded `units` and `dongles`.
#[cfg(feature = "sim")]
fn simulated_changed<T>(
    units: &HashMap<DeviceAddress, u64>,
    dongles: &HashMap<DeviceAddress, (u64, T, oneshot::Sender<()>)>,
    snapshot: &odyssey_sim::Snapshot,
) -> bool {
    let plugged_units = snapshot.units.iter().filter(|unit| unit.usb);
    let plugged_dongles = snapshot.dongles.iter().filter(|dongle| dongle.usb);
    plugged_units.clone().count() != units.len()
        || plugged_dongles.clone().count() != dongles.len()
        || plugged_units
            .into_iter()
            .any(|unit| units.get(&unit.uuid) != Some(&unit.usb_generation))
        || plugged_dongles.into_iter().any(|dongle| {
            dongles
                .get(&dongle.uuid)
                .is_none_or(|(generation, ..)| *generation != dongle.usb_generation)
        })
}

impl UsbDeviceManager {
    fn new(context: DeviceTaskContext) -> Self {
        let device_handles = DeviceHandles::default();
        Self {
            #[cfg(target_os = "linux")]
            system_bluetooth: system_bluetooth::SystemBluetooth::spawn(
                context.clone(),
                device_handles.clone(),
            ),
            context,
            device_handles,
            hubs: Vec::new(),
            probes: Probes::new(),
            direct_usb_id_to_uuid: HashMap::new(),
            last_uuid_by_pid: HashMap::new(),
            dfu_devices: HashMap::new(),
            refused: HashMap::new(),
            logged_device_ids: Vec::new(),
            #[cfg(feature = "sim")]
            simulated: None,
            #[cfg(feature = "sim")]
            discovery: true,
        }
    }

    /// False for a simulator build that leaves the physical radios and USB bus alone.
    #[cfg(target_os = "linux")]
    #[cfg_attr(
        not(feature = "sim"),
        expect(
            clippy::unused_self,
            reason = "only a simulator build can turn hardware discovery off"
        )
    )]
    fn scans_hardware(&self) -> bool {
        #[cfg(feature = "sim")]
        return self.discovery;
        #[cfg(not(feature = "sim"))]
        true
    }

    #[cfg(feature = "sim")]
    fn with_simulator(mut self, simulation: Simulation) -> Self {
        self.simulated = simulation.simulator.map(|simulator| SimulatedDevices {
            changes: simulator.handle().subscribe(),
            simulator,
            dongles: HashMap::new(),
            units: HashMap::new(),
        });
        self.discovery = simulation.discovery;
        self
    }

    async fn run(mut self) -> ! {
        #[cfg(feature = "sim")]
        let discovery = self.discovery;
        #[cfg(not(feature = "sim"))]
        let discovery = true;
        // A unit that picks its own transport switches its reports to USB the moment a
        // host configures it and back to BLE when the cable goes, so the hub has to
        // follow within milliseconds rather than at the next periodic scan.
        let mut hotplug = match discovery.then(find::watch) {
            Some(Ok(watch)) => Some(watch),
            Some(Err(e)) => {
                warn!("USB hotplug events unavailable, scanning every {SCAN_INTERVAL:?} only: {e}");
                None
            }
            None => None,
        };
        loop {
            let devices = if discovery {
                match find::list().await {
                    Ok(devices) => devices,
                    Err(error) => {
                        warn!("Failed to list USB devices: {error}");
                        sleep(SCAN_FAILURE_RETRY_DELAY).await;
                        continue;
                    }
                }
            } else {
                Vec::new()
            };
            self.scan(&devices).await;
            self.register_until_next_scan(hotplug.as_mut()).await;
        }
    }

    /// Registers units as soon as they are open, until it is time for another scan.
    async fn register_until_next_scan(&mut self, hotplug: Option<&mut Watch>) {
        let next_scan = wait_for_next_scan(hotplug);
        tokio::pin!(next_scan);
        loop {
            #[cfg(feature = "sim")]
            let simulated_change = simulated_change(self.simulated.as_mut());
            #[cfg(not(feature = "sim"))]
            let simulated_change = std::future::pending::<()>();
            let (usb_id, probed) = tokio::select! {
                () = &mut next_scan => return,
                () = simulated_change => return,
                finished = self.probes.finished() => finished,
            };
            match probed {
                Ok(probed) => self.on_probed(usb_id, probed).await,
                Err(error) => {
                    error!(
                        "Opening USB device {usb_id} failed, the next scan tries again: {error}"
                    );
                }
            }
        }
    }

    /// Never waits for a device, so one that doesn't answer can't hide what happens to others.
    async fn scan(&mut self, devices: &[UsbDevice]) {
        self.log_scan(devices);
        self.stop_hub_managers_of_removed_hubs(devices);
        self.device_handles.forget_finished();
        let plugged = devices.iter().map(usb_id).collect();
        self.probes.retain(&plugged);
        self.forget_unplugged_refused(&plugged).await;

        let mut present = PresentUsbDevices::default();
        let mut found_new = false;
        for device in devices {
            match device.product() {
                ProductId::MarkerBoard => self.on_marker_control_board(device, &mut present),
                // Desktop's dongle updater looks for the bootloaders itself.
                ProductId::Mux if device.kind() == Kind::Bootloader => {}
                ProductId::Mux => self.on_hub_device(device),
                // ATS Lites in BLE mode are enumerated too, for DFU/pairing support: a unit is
                // connected with connect_usb_any_mode(), which works regardless of transport mode.
                ProductId::AtsVm | ProductId::AtsLite | ProductId::AtsPro => {
                    found_new |= self.on_direct_usb_device(device, &mut present);
                }
            }
        }

        #[cfg(feature = "sim")]
        self.scan_simulated(&mut present).await;

        self.reconcile_direct_usb_disconnects(&present).await;
        self.reconcile_dfu_disconnects(&present).await;
        // A unit that was just plugged in gets until the next scan to answer over its cable, which
        // goes before Bluetooth.
        #[cfg(target_os = "linux")]
        if self.scans_hardware() && !found_new {
            self.system_bluetooth.request_scan();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = found_new;
    }

    /// Stops the hub manager of every hub that is no longer plugged in, letting it unregister its
    /// dongle and BLE devices.
    fn stop_hub_managers_of_removed_hubs(&mut self, devices: &[UsbDevice]) {
        let hubs = std::mem::take(&mut self.hubs);
        for hub in hubs {
            let still_present = devices
                .iter()
                .any(|device| device.kind() == Kind::Dongle && device.id() == hub.id);
            if still_present {
                self.hubs.push(hub);
                continue;
            }
            // Do not abort: the manager must remove its dongle and detach its BLE events.
            // It finishes the current bounded device operation before handling shutdown.
            let _ = hub.shutdown.send(());
            tokio::spawn(async move {
                match hub.task.await {
                    Ok(()) => info!("Hub manager task exited"),
                    Err(error) => warn!("Hub manager task failed during shutdown: {error}"),
                }
            });
        }
    }

    /// Starts a task for a dongle unless one is already running for it.
    ///
    /// The task also opens the connection. A dongle that never answers, or whose connection
    /// panics, then costs only its own task and not the scan that finds every other device.
    fn on_hub_device(&mut self, dongle: &UsbDevice) {
        let id = dongle.id();
        let existing = self.hubs.iter().position(|hub| hub.id == id);
        if let Some(index) = existing {
            if !self.hubs[index].task.is_finished() {
                trace!("Hub already being managed, skipping: {id:?}");
                return;
            }
            // The task finished. Dropping it lets the dongle get a fresh one.
            let finished = self.hubs.remove(index).task.now_or_never();
            if let Some(Err(error)) = finished {
                error!("Dongle task failed, starting it again: {error}");
            }
        }

        info!("Attempting to connect to hub/dongle device");
        let info = dongle.info().clone();
        let serial = info.serial_number().unwrap_or("unknown").to_owned();
        let (shutdown, shutdown_rx) = oneshot::channel();
        let span = log_spans::dongle(&serial);
        let task = tokio::spawn(
            serve_dongle(
                move || MuxDevice::connect_usb(info.clone()),
                serial,
                self.context.clone(),
                self.device_handles.clone(),
                shutdown_rx,
            )
            .instrument(span),
        );
        self.hubs.push(RunningHub { id, task, shutdown });
    }

    #[cfg(feature = "sim")]
    async fn scan_simulated(&mut self, present: &mut PresentUsbDevices) {
        let Some(mut simulated) = self.simulated.take() else {
            return;
        };
        let snapshot = simulated.changes.borrow_and_update().clone();
        let stale: Vec<DeviceAddress> = simulated
            .dongles
            .iter()
            .filter(|(uuid, (generation, task, _))| {
                task.is_finished()
                    || snapshot
                        .dongle(**uuid)
                        .is_none_or(|dongle| !dongle.usb || dongle.usb_generation != *generation)
            })
            .map(|(uuid, _)| *uuid)
            .collect();
        for uuid in stale {
            if let Some((_, task, shutdown)) = simulated.dongles.remove(&uuid) {
                let _ = shutdown.send(());
                if let Err(error) = task.await {
                    warn!("Simulated hub task failed during shutdown: {error}");
                }
            }
        }
        for dongle in snapshot.dongles.iter().filter(|dongle| dongle.usb) {
            if simulated.dongles.contains_key(&dongle.uuid) {
                continue;
            }
            let hub = match simulated
                .simulator
                .connect_dongle(dongle.uuid)
                .await
                .and_then(Session::into_device)
            {
                Ok(hub) => hub,
                Err(error) => {
                    warn!("Failed to connect to simulated dongle: {error}");
                    continue;
                }
            };
            match hub.subscribe_device_list().await {
                Ok(()) => {
                    let (shutdown, shutdown_rx) = oneshot::channel();
                    let serial = format!("SIM-{}", odyssey_sim::uuid_text::format(&dongle.uuid));
                    let span = log_spans::dongle(&serial);
                    let serve = HubManager::serve(HubManagerInit {
                        hub,
                        serial,
                        context: self.context.clone(),
                        device_handles: self.device_handles.clone(),
                        shutdown: shutdown_rx,
                    });
                    let task = tokio::spawn(serve.instrument(span));
                    simulated
                        .dongles
                        .insert(dongle.uuid, (dongle.usb_generation, task, shutdown));
                }
                Err(error) => warn!("Failed to subscribe to simulated dongle: {error}"),
            }
        }
        let plugged = snapshot.units.iter().filter(|unit| unit.usb);
        for unit in plugged.clone() {
            let id = format!("sim:{}", odyssey_sim::uuid_text::format(&unit.uuid));
            if simulated.units.get(&unit.uuid) != Some(&unit.usb_generation) {
                // A watch receiver may coalesce an unplug/replug into one snapshot.
                // Force replacement of the old control channel without replacing its
                // handler, which may still be receiving BLE events for this UUID.
                self.direct_usb_id_to_uuid.remove(&id);
            }
            present.direct_usb_ids.insert(id.clone());
            let connected = match self.direct_usb_id_to_uuid.get(&id) {
                Some(uuid) => self.device_handles.running(*uuid).is_some(),
                None => false,
            };
            if !connected {
                self.on_simulated_unit(simulated.simulator.connect_unit_usb(unit.uuid).await, id)
                    .await;
            }
        }
        simulated.units = plugged
            .map(|unit| (unit.uuid, unit.usb_generation))
            .collect();
        self.simulated = Some(simulated);
    }
}

/// Waits for a dongle to connect, then serves it until it disconnects or `shutdown` fires.
///
/// A dongle that can't be opened is listed until it can. One outside the protocol range is only
/// listed. Its update goes through the stock
/// bootloader, which needs no protocol traffic.
async fn serve_dongle<C>(
    connect: impl Fn() -> C,
    serial: String,
    context: DeviceTaskContext,
    device_handles: DeviceHandles,
    mut shutdown: oneshot::Receiver<()>,
) where
    C: Future<Output = odyssey_usb::Result<Session<MuxDevice>>>,
{
    let mut refused = Refused::default();
    let session = tokio::select! {
        biased;
        _ = &mut shutdown => None,
        session = open_dongle(connect, &serial, &context, &mut refused) => Some(session),
    };
    let state = match session {
        Some(Ok(Session::Ready { device, .. } | Session::UpdateOnly { device, .. })) => {
            info!("Connected dongle {serial}");
            match device.subscribe_device_list().await {
                Ok(()) => {
                    info!("Subscribed to device list changes");
                    return HubManager::serve(HubManagerInit {
                        hub: device,
                        serial,
                        context,
                        device_handles,
                        shutdown,
                    })
                    .await;
                }
                Err(e) => error!("Failed to subscribe to device list: {e}"),
            }
            None
        }
        Some(Ok(Session::UpdateRequired | Session::DfuOnly { .. })) => {
            Some(DongleState::UpdateRequired)
        }
        Some(Ok(Session::DesktopUpdateRequired)) => Some(DongleState::DesktopUpdateRequired),
        Some(Err(e)) => {
            warn!("Failed to connect to USB hub device: {e}");
            None
        }
        None => None,
    };
    if let Some(state) = state {
        warn!("Dongle {serial} is {state:?}; listing it without talking to it");
        list_unserved_dongle(context, serial, state, shutdown).await;
    } else if refused.is_listed() {
        context
            .send_message(Message::DongleDisconnect(serial))
            .await;
    }
}

/// Resolves when a simulated device is plugged, unplugged or reset.
#[cfg(feature = "sim")]
async fn simulated_change(simulated: Option<&mut SimulatedDevices>) {
    if let Some(simulated) = simulated {
        let SimulatedDevices {
            changes,
            dongles,
            units,
            ..
        } = simulated;
        let changed = changes
            .wait_for(|snapshot| simulated_changed(units, dongles, snapshot))
            .await;
        // A stopped simulator has nothing more to report.
        if changed.is_ok() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// The opaque id the manager knows a USB device by. A device that enumerates again gets another.
fn usb_id(device: &UsbDevice) -> String {
    format!("{:?}", device.id())
}

/// Waits for `connect`, and says so in the log when it takes long.
async fn warn_if_slow<T>(what: &str, connect: impl Future<Output = T>) -> T {
    tokio::pin!(connect);
    if let Ok(connected) = tokio::time::timeout(SLOW_CONNECT, &mut connect).await {
        return connected;
    }
    warn!("{what} has not connected after {SLOW_CONNECT:?}, still waiting");
    connect.await
}

/// Sleeps until the next periodic scan, or less if the OS reports a USB device arriving or
/// leaving.
async fn wait_for_next_scan(hotplug: Option<&mut Watch>) {
    let Some(hotplug) = hotplug else {
        sleep(SCAN_INTERVAL).await;
        return;
    };
    tokio::select! {
        () = sleep(SCAN_INTERVAL) => {}
        event = hotplug.next() => debug!("USB hotplug: {event:?}"),
    }
}

impl UsbDeviceManager {
    fn log_scan(&mut self, devices: &[UsbDevice]) {
        let ids: Vec<_> = devices.iter().map(UsbDevice::id).collect();
        if ids == self.logged_device_ids {
            tracing::trace!("USB scan: {} device(s), unchanged", devices.len());
            return;
        }
        self.logged_device_ids = ids;
        tracing::info!("USB scan: {} device(s) enumerated", devices.len());
        for dev in devices {
            tracing::info!(
                "USB scan entry: id={:?} PID={:04x} serial={:?} is a {:?} ({:?})",
                dev.id(),
                dev.info().product_id(),
                dev.info().serial_number(),
                dev.product(),
                dev.kind()
            );
            tracing::debug!("USB scan entry full: {:?}", dev);
        }
    }
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use odyssey_common::ScreenId;
    use odyssey_hub_common::accessory::{
        AccessoryInfo, AccessoryInfoMap, AccessoryRadio, AccessoryRadioInfo, AccessoryType,
    };
    use odyssey_hub_common::device::DeviceGate;
    use odyssey_protocol::v1::HostHello;
    use odyssey_sim::{
        Command, DONGLE_UUID, Simulator, Target, UNIT_UUID, accessory_uuid, dongle_uuid, unit_uuid,
    };
    #[cfg(target_os = "linux")]
    use odyssey_usb::find::bootloader_id;
    use tokio_util::task::AbortOnDropHandle;

    use super::*;
    use crate::accessories::{AccessoryRadios, MarkerDemand, accessory_manager};

    async fn next(messages: &mut mpsc::Receiver<Message>) -> Message {
        tokio::time::timeout(Duration::from_secs(5), messages.recv())
            .await
            .expect("the manager reports within the scan interval")
            .expect("the manager keeps running")
    }

    #[tokio::test]
    async fn every_simulated_unit_and_dongle_is_managed_without_usb_discovery() {
        let simulator = Simulator::new();
        let control = simulator.handle();
        let (second_unit, second_dongle) = (unit_uuid(1), dongle_uuid(1));
        control
            .execute(Command::AddUnit { uuid: second_unit })
            .await
            .unwrap();
        control
            .execute(Command::AddDongle {
                uuid: second_dongle,
            })
            .await
            .unwrap();
        let (message_channel, mut messages) = mpsc::channel(64);
        let manager = tokio::spawn(device_tasks(
            message_channel,
            broadcast::channel(16).0,
            SavedSettings::default(),
            Simulation {
                simulator: Some(simulator),
                discovery: false,
            },
        ));

        for unit in [UNIT_UUID, second_unit] {
            control
                .execute_on(Target::unit(unit), Command::UnitUsb { plugged: true })
                .await
                .unwrap();
        }
        let mut units = HashSet::new();
        while units.len() < 2 {
            if let Message::Connect(device, _) = next(&mut messages).await {
                units.insert(device.uuid);
            }
        }
        assert_eq!(units, HashSet::from([UNIT_UUID, second_unit]));

        for dongle in [DONGLE_UUID, second_dongle] {
            control
                .execute_on(Target::dongle(dongle), Command::DongleUsb { plugged: true })
                .await
                .unwrap();
        }
        let mut dongles = HashSet::new();
        while dongles.len() < 2 {
            if let Message::DongleConnect(dongle, _) = next(&mut messages).await {
                dongles.insert(dongle.id);
            }
        }
        assert_eq!(
            dongles,
            HashSet::from(["SIM-53494d000002".to_owned(), "SIM-53494d000102".to_owned()])
        );

        control
            .execute(Command::RemoveUnit { uuid: second_unit })
            .await
            .unwrap();
        loop {
            if let Message::Disconnect(device) = next(&mut messages).await {
                assert_eq!(device.uuid, second_unit);
                break;
            }
        }
        manager.abort();
    }

    fn context(message_channel: mpsc::Sender<Message>) -> DeviceTaskContext {
        DeviceTaskContext::new(
            message_channel,
            broadcast::channel(16).0,
            SavedSettings::default(),
        )
    }

    /// A device at `address` as the system lists it. There is no such device, so opening it fails
    /// at once.
    #[cfg(target_os = "linux")]
    fn listed(product_id: u16, address: u8, bootloader: bool) -> UsbDevice {
        let device = find::made_up::MadeUp {
            vendor_id: odyssey_protocol::USB_VENDOR_ID,
            product_id,
            serial: Some(&format!("0102030405{address:02X}")),
            address,
            dfu_protocol: Some(if bootloader { 2 } else { 1 }),
        };
        UsbDevice::from_info(device.info().expect("it is written")).expect("it is ours")
    }

    /// A tracker at `address`, or its bootloader.
    #[cfg(target_os = "linux")]
    fn listed_tracker(address: u8, bootloader: bool) -> UsbDevice {
        let id = ProductId::AtsPro as u16;
        let id = if bootloader { bootloader_id(id) } else { id };
        listed(id, address, bootloader)
    }

    /// Runs the manager on a fixed set of USB devices until `done`.
    #[cfg(target_os = "linux")]
    async fn scan_until<T>(
        manager: &mut UsbDeviceManager,
        devices: &[UsbDevice],
        done: impl Future<Output = T>,
    ) -> T {
        let scanning = async {
            loop {
                manager.scan(devices).await;
                manager.register_until_next_scan(None).await;
            }
        };
        tokio::select! {
            done = done => done,
            () = scanning => unreachable!("scans forever"),
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_tracker_that_hangs_or_panics_holds_up_no_other() {
        let simulator = Simulator::new();
        simulator
            .handle()
            .execute(Command::UnitUsb { plugged: true })
            .await
            .unwrap();
        let (message_channel, mut messages) = mpsc::channel(64);
        let mut manager = UsbDeviceManager::new(context(message_channel));
        manager.discovery = false;
        let hangs = listed_tracker(1, false);
        let panics = listed_tracker(2, false);
        let works = listed_tracker(3, false);
        let bootloader = listed_tracker(4, true);
        let unit = simulator.connect_unit_usb(UNIT_UUID).await;
        let probes = &mut manager.probes;
        probes.start(&usb_id(&hangs), std::future::pending());
        probes.start(&usb_id(&panics), async { panic!("a broken descriptor") });
        probes.start(&usb_id(&works), direct_usb::probe_session(unit));

        let mut devices = vec![hangs.clone(), panics, works, bootloader];
        let listed = scan_until(&mut manager, &devices, async {
            let mut listed = HashSet::new();
            while listed.len() < 2 {
                if let Message::Connect(device, _) | Message::Found(_, device) =
                    next(&mut messages).await
                {
                    listed.insert(device.uuid);
                }
            }
            listed
        })
        .await;
        assert_eq!(listed, HashSet::from([UNIT_UUID, [1, 2, 3, 4, 5, 4]]));

        // Both are unplugged while the first one still hangs.
        devices.truncate(2);
        let gone = scan_until(&mut manager, &devices, async {
            let mut gone = HashSet::new();
            while gone.len() < 2 {
                if let Message::Disconnect(Device { uuid, .. }) | Message::Lost(_, uuid) =
                    next(&mut messages).await
                {
                    gone.insert(uuid);
                }
            }
            gone
        })
        .await;
        assert_eq!(gone, listed);
        assert!(manager.probes.is_running(&usb_id(&hangs)));
        manager.scan(&[]).await;
        assert!(!manager.probes.is_running(&usb_id(&hangs)));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_bootloader_of_a_dongle_is_not_opened() {
        let mut manager = UsbDeviceManager::new(context(mpsc::channel(1).0));
        let dongle = ProductId::Mux as u16;
        let bootloader = listed(bootloader_id(dongle), 1, true);
        let factory_bootloader = listed(find::DONGLE_FACTORY_BOOTLOADER_ID, 2, true);
        manager.scan(&[bootloader, factory_bootloader]).await;
        assert!(manager.hubs.is_empty());
        manager.scan(&[listed(dongle, 3, false)]).await;
        assert_eq!(manager.hubs.len(), 1);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(start_paused = true)]
    async fn a_bluetooth_service_that_never_answers_does_not_hold_up_the_scan() {
        let mut manager = UsbDeviceManager::new(context(mpsc::channel(1).0));
        manager.system_bluetooth = system_bluetooth::SystemBluetooth::hanging();
        for _ in 0..3 {
            tokio::time::timeout(Duration::from_secs(1), manager.scan(&[]))
                .await
                .expect("the scan doesn't wait for Bluetooth");
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_dongle_that_connects_is_listed_until_it_is_unplugged() {
        let simulator = Simulator::new();
        simulator
            .handle()
            .execute_on(
                Target::dongle(DONGLE_UUID),
                Command::DongleUsb { plugged: true },
            )
            .await
            .unwrap();
        let (message_channel, mut messages) = mpsc::channel(64);
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            serve_dongle(
                || simulator.connect_dongle(DONGLE_UUID),
                "serial".to_owned(),
                context(message_channel),
                DeviceHandles::default(),
                shutdown_rx,
            )
            .await;
        });
        let Message::DongleConnect(dongle, _) = next(&mut messages).await else {
            panic!("expected DongleConnect");
        };
        assert_eq!(dongle.id, "serial");
        shutdown.send(()).expect("the task serves the dongle");
        loop {
            if let Message::DongleDisconnect(id) = next(&mut messages).await {
                assert_eq!(id, "serial");
                break;
            }
        }
        task.await.expect("the task ends");
    }

    /// Plugs in a dongle whose firmware has the protocol version `dongle`, paired with a tracker
    /// whose firmware has `tracker`. Returns how the hub lists the dongle and, through a dongle
    /// that it uses, the tracker.
    async fn listed_as(tracker: [u16; 3], dongle: [u16; 3]) -> (DongleState, Option<DeviceGate>) {
        let simulator = Simulator::new();
        for command in [
            Command::UnitProtocol { protocol: tracker },
            Command::DongleProtocol { protocol: dongle },
            Command::DongleUsb { plugged: true },
            Command::Pair { timeout_ms: 1000 },
        ] {
            let done = simulator.handle().execute(command).await;
            done.expect("the simulator runs");
        }
        let (message_channel, mut messages) = mpsc::channel(64);
        let (_shutdown, shutdown_rx) = oneshot::channel();
        let _task = AbortOnDropHandle::new(tokio::spawn(async move {
            serve_dongle(
                || simulator.connect_dongle(DONGLE_UUID),
                "serial".to_owned(),
                context(message_channel),
                DeviceHandles::default(),
                shutdown_rx,
            )
            .await;
        }));
        let Message::DongleConnect(dongle, _) = next(&mut messages).await else {
            panic!("expected DongleConnect");
        };
        if dongle.state != DongleState::Ready {
            return (dongle.state, None);
        }
        loop {
            if let Message::Connect(tracker, _) | Message::Found(_, tracker) =
                next(&mut messages).await
            {
                return (dongle.state, Some(tracker.gate));
            }
        }
    }

    #[tokio::test]
    async fn only_the_device_from_another_protocol_family_is_refused() {
        let older = [0, 5, 0];
        let newer = |[major, minor, _]: [u16; 3]| [major, minor + 1, 0];
        let tracker = HostHello::TO_TRACKER.protocol;
        let dongle = HostHello::TO_DONGLE.protocol;
        let ready = |gate| (DongleState::Ready, Some(gate));
        for (tracker, dongle, expected) in [
            (tracker, dongle, ready(DeviceGate::None)),
            (older, dongle, ready(DeviceGate::UpdateRequired)),
            (
                newer(tracker),
                dongle,
                ready(DeviceGate::DesktopUpdateRequired),
            ),
            (tracker, older, (DongleState::UpdateRequired, None)),
            (
                tracker,
                newer(dongle),
                (DongleState::DesktopUpdateRequired, None),
            ),
        ] {
            assert_eq!(
                listed_as(tracker, dongle).await,
                expected,
                "tracker {tracker:?}, dongle {dongle:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_dongle_that_never_answers_is_given_up_when_it_is_unplugged() {
        let (message_channel, mut messages) = mpsc::channel(1);
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(serve_dongle(
            std::future::pending,
            "serial".to_owned(),
            context(message_channel),
            DeviceHandles::default(),
            shutdown_rx,
        ));
        sleep(SLOW_CONNECT * 2).await;
        assert!(!task.is_finished(), "a slow dongle may still connect");
        shutdown.send(()).expect("the task waits for the dongle");
        task.await.expect("the task ends");
        assert!(messages.recv().await.is_none(), "it was never listed");
    }

    /// A simulated dongle, plugged in, and an accessory manager that uses it.
    struct SimulatedDongle {
        control: odyssey_sim::SimulatorHandle,
        radio: AccessoryRadio,
        radios: AccessoryRadios,
        configured: tokio::sync::watch::Sender<AccessoryInfoMap>,
        demand: MarkerDemand,
        _tasks: tokio::task::JoinSet<()>,
    }

    impl SimulatedDongle {
        async fn new() -> Self {
            let simulator = Simulator::new();
            let control = simulator.handle();
            let (message_channel, mut messages) = mpsc::channel(64);
            let events = broadcast::channel(16).0;
            let mut tasks = tokio::task::JoinSet::new();
            let devices = device_tasks(
                message_channel,
                events.clone(),
                SavedSettings::default(),
                Simulation {
                    simulator: Some(simulator),
                    discovery: false,
                },
            );
            tasks.spawn(async move {
                let _ = devices.await;
            });
            control
                .execute(Command::DongleUsb { plugged: true })
                .await
                .expect("the simulator runs");
            let dongles = crate::dongle_list::DongleList::default();
            let (dongle, commands) = loop {
                if let Message::DongleConnect(dongle, commands) = next(&mut messages).await {
                    break (dongle, commands);
                }
            };
            let radio = AccessoryRadio::Dongle {
                id: dongle.id.clone(),
            };
            dongles.upsert(dongle, commands);

            let demand = MarkerDemand::default();
            let (radios, commands) = AccessoryRadios::new();
            let (configured, info) = tokio::sync::watch::channel(HashMap::default());
            tasks.spawn(accessory_manager(
                events,
                info,
                tokio::sync::watch::Sender::default(),
                crate::device_list::DeviceList::default(),
                demand.subscribe(),
                dongles,
                radios.clone(),
                commands,
                false,
                tokio_util::sync::CancellationToken::new(),
            ));
            Self {
                control,
                radio,
                radios,
                configured,
                demand,
                _tasks: tasks,
            }
        }

        async fn wait_for(&self, what: &str, ready: impl Fn(&[AccessoryRadioInfo]) -> bool) {
            let mut radios = self.radios.snapshots.subscribe();
            tokio::time::timeout(
                Duration::from_secs(5),
                radios.wait_for(|radios| ready(radios)),
            )
            .await
            .unwrap_or_else(|_elapsed| panic!("{what}"))
            .expect("the accessory manager runs");
        }

        /// Puts `board` in pairing mode, pairs it and saves it for `screen`.
        async fn pair(&self, board: [u8; 6], screen: Option<ScreenId>) -> Result<(), String> {
            self.control
                .execute(Command::MarkerPairing { uuid: board })
                .await
                .expect("the simulator has the board");
            self.wait_for("the dongle finds the board", |radios| {
                radios
                    .iter()
                    .any(|radio| radio.nearby.iter().any(|found| found.address == board))
            })
            .await;
            let info = AccessoryInfo {
                screen_id: screen,
                radio: self.radio.clone(),
                ..AccessoryInfo::with_defaults("Board", AccessoryType::MarkerControlBoard)
            };
            self.radios.enroll(board, info.clone()).await?;
            self.configured.send_modify(|configured| {
                configured.insert(board, info);
            });
            self.wait_for("the board tells its version", |radios| {
                radios
                    .iter()
                    .flat_map(|radio| &radio.connections)
                    .any(|found| found.address == board && found.firmware_version.is_some())
            })
            .await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_simulated_marker_board_pairs_through_the_dongle_and_lights_on_demand() {
        const SCREEN: ScreenId = ScreenId::new(2);
        let board = accessory_uuid(0);
        let dongle = SimulatedDongle::new().await;
        dongle.pair(board, Some(SCREEN)).await.unwrap();
        let mut state = dongle.control.subscribe();
        for expected in [true, false] {
            let held = expected.then(|| dongle.demand.acquire(Some(SCREEN)));
            tokio::time::timeout(
                Duration::from_secs(5),
                state.wait_for(|state| state.accessory(board).unwrap().lit == expected),
            )
            .await
            .expect("the board follows the demand")
            .unwrap();
            drop(held);
        }
    }

    #[tokio::test]
    async fn a_full_dongle_gives_the_place_of_a_forgotten_board_to_a_new_one() {
        let dongle = SimulatedDongle::new().await;
        let boards: Vec<_> = (10..)
            .map(accessory_uuid)
            .take(odyssey_protocol::accessory::BOND_CAPACITY + 1)
            .collect();
        for &uuid in &boards {
            let kind = odyssey_sim::AccessoryKind::MarkerBoard;
            dongle
                .control
                .execute(Command::AddAccessory { uuid, kind })
                .await
                .unwrap();
        }
        let (&new, paired) = boards.split_last().unwrap();
        for &board in paired {
            dongle.pair(board, None).await.unwrap();
        }
        // Every board is still in use, so none loses its place.
        let error = dongle.pair(new, None).await.unwrap_err();
        assert!(error.contains("already has 6 marker boards"), "{error}");

        let saved = dongle.configured.borrow().clone();
        let forgotten = paired[1];
        dongle.configured.send_modify(|configured| {
            configured.remove(&forgotten);
        });
        dongle.pair(new, None).await.unwrap();
        for &board in paired {
            assert_eq!(
                dongle.radios.reset_marker_mode(board, &saved).await.is_ok(),
                board != forgotten,
                "{board:02x?}"
            );
        }
    }
}
