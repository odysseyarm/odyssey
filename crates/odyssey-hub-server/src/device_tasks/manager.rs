//! The USB device manager: the scan loop behind `device_tasks`.
//!
//! Each scan gives units plugged in over USB a handler (`direct_usb`), gives each dongle a hub
//! manager, lists units sitting in their bootloader (`bootloader_devices`) and, on Linux, links
//! bonded units in reach of the system Bluetooth adapter (`system_bluetooth`).

mod bootloader_devices;
mod direct_usb;
#[cfg(target_os = "linux")]
mod system_bluetooth;

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU8;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures::{FutureExt as _, StreamExt as _};
use nusb::MaybeFuture as _;
use nusb::hotplug::HotplugWatch;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::Event;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::ProductId;
use odyssey_usb::device::{MuxDevice, Session};
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio::time::sleep;
use tracing::{debug, error, info, trace, warn};

use super::context::{
    DeviceAddress, DeviceHandles, DeviceOffsets, DeviceTaskContext, ScreenCalibrations,
    ShotDelayWatchers, ShotDelays,
};
use super::hub_manager::{HubManager, HubManagerInit, list_unserved_dongle};
use super::messages::{DongleState, Message};

/// The application version in USB string descriptor 4, `None` when it is missing or
/// is not an Odyssey release version.
fn read_firmware_identity(info: &nusb::DeviceInfo) -> Option<FirmwareVersion> {
    let device = info.open().wait().ok()?;
    let language = device
        .get_string_descriptor_supported_languages(Duration::from_secs(3))
        .wait()
        .ok()?
        .next()?;
    device
        .get_string_descriptor(NonZeroU8::new(4)?, language, Duration::from_secs(3))
        .wait()
        .ok()?
        .parse()
        .ok()
}

/// Nordic Semiconductor's USB vendor id, which every Odyssey unit enumerates under.
const ODYSSEY_USB_VENDOR_ID: u16 = 0x1915;

/// Pause between USB scans. A plug or unplug the OS reports starts a scan at once.
const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// How long a dongle may take to connect before the log says so.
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
#[cfg_attr(
    feature = "sim",
    expect(
        clippy::too_many_arguments,
        reason = "one handle per channel or list the tasks share; grouping would only rename them"
    )
)]
pub(crate) async fn device_tasks(
    message_channel: mpsc::Sender<Message>,
    screen_calibrations: ScreenCalibrations,
    screen_groups: crate::screen_group_store::ScreenGroupStore,
    device_offsets: DeviceOffsets,
    device_shot_delays: ShotDelays,
    shot_delay_watch: ShotDelayWatchers,
    event_sender: broadcast::Sender<Event>,
    #[cfg(feature = "sim")] simulation: Simulation,
) -> Result<(), std::convert::Infallible> {
    tracing::info!("device_tasks starting");
    let context = DeviceTaskContext {
        message_channel,
        screen_calibrations,
        screen_groups,
        device_offsets,
        zero_bases: Arc::default(),
        device_shot_delays,
        shot_delay_watch,
        event_sender,
        direct_usb_handler_uuids: Arc::new(Mutex::new(HashSet::new())),
        bond_names: Arc::new(Mutex::new(HashMap::new())),
        screens_dir: odyssey_hub_common::config::screens_dir()
            .ok()
            .map(Arc::from),
    };
    let manager = UsbDeviceManager::new(context);
    #[cfg(feature = "sim")]
    let manager = manager.with_simulator(simulation);
    manager.run().await
}

/// A dongle's task and the USB device it serves.
struct RunningHub {
    info: nusb::DeviceInfo,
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
    /// UUID by opaque USB device id, once a unit has been probed successfully.
    direct_usb_id_to_uuid: HashMap<String, DeviceAddress>,
    /// The last uuid seen for each product id, which is how a bootloader that
    /// reports a placeholder serial can still be matched to the device that just
    /// detached. See `migration`.
    last_uuid_by_pid: HashMap<u16, DeviceAddress>,
    /// USB ids of DFU-only peripherals and recovery devices, with their device-list entries.
    dfu_devices: HashMap<String, Device>,
    /// Devices in the last scan whose list was logged. The timer rescans every
    /// `SCAN_INTERVAL`, so an unchanged list is not logged again.
    logged_device_ids: Vec<nusb::DeviceId>,
    /// Bonded units reached through the system Bluetooth adapter.
    #[cfg(target_os = "linux")]
    system_bluetooth: system_bluetooth::SystemBluetoothUnits,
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
        Self {
            context,
            device_handles: Arc::new(Mutex::new(HashMap::new())),
            hubs: Vec::new(),
            direct_usb_id_to_uuid: HashMap::new(),
            last_uuid_by_pid: HashMap::new(),
            dfu_devices: HashMap::new(),
            logged_device_ids: Vec::new(),
            #[cfg(target_os = "linux")]
            system_bluetooth: system_bluetooth::SystemBluetoothUnits::default(),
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
        let mut hotplug = match discovery.then(nusb::watch_devices) {
            Some(Ok(watch)) => Some(Box::pin(watch)),
            Some(Err(e)) => {
                warn!("USB hotplug events unavailable, scanning every {SCAN_INTERVAL:?} only: {e}");
                None
            }
            None => None,
        };
        loop {
            let devices = if discovery {
                match nusb::list_devices().await {
                    Ok(devices) => devices.collect::<Vec<_>>(),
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
            tokio::select! {
                () = wait_for_next_scan(hotplug.as_mut()) => {}
                () = self.simulated_change() => {}
            }
        }
    }

    /// Resolves when a simulated device is plugged, unplugged or reset.
    async fn simulated_change(&mut self) {
        #[cfg(feature = "sim")]
        if let Some(simulated) = &mut self.simulated {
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

    async fn scan(&mut self, devices: &[nusb::DeviceInfo]) {
        self.log_scan(devices);
        self.stop_hub_managers_of_removed_hubs(devices);
        self.forget_finished_handlers().await;

        let mut present = PresentUsbDevices::default();
        for dev_info in devices {
            if dev_info.vendor_id() != ODYSSEY_USB_VENDOR_ID {
                continue;
            }
            let device_type =
                |pid| crate::firmware::device_type_from_vid_pid(dev_info.vendor_id(), pid);
            if device_type(dev_info.product_id()).or_else(|| {
                dev_info
                    .product_id()
                    .checked_sub(0x10)
                    .and_then(device_type)
            }) == Some("marker-control-board")
            {
                self.on_marker_control_board(dev_info, &mut present).await;
                continue;
            }
            // Anything without an Odyssey product id, as application or bootloader, is skipped.
            let Some(product_id) = ProductId::from_u16(dev_info.product_id()).or_else(|| {
                dev_info
                    .product_id()
                    .checked_sub(0x10)
                    .and_then(ProductId::from_u16)
            }) else {
                continue;
            };
            // ATS Lites in BLE mode are enumerated too, for DFU/pairing support: a unit is
            // connected with connect_usb_any_mode(), which works regardless of transport mode.
            if product_id == ProductId::Mux {
                self.on_hub_device(dev_info);
            } else {
                self.on_direct_usb_device(dev_info, product_id, &mut present)
                    .await;
            }
        }

        #[cfg(feature = "sim")]
        self.scan_simulated(&mut present).await;

        self.reconcile_direct_usb_disconnects(&present).await;
        self.reconcile_dfu_disconnects(&present).await;
        // Last, so a unit that is on a cable this scan already has its handler.
        #[cfg(target_os = "linux")]
        if self.scans_hardware() {
            self.scan_system_bluetooth().await;
        }
    }

    /// Stops the hub manager of every hub that is no longer plugged in (compared by
    /// `DeviceInfo::id()`), letting it unregister its dongle and BLE devices.
    fn stop_hub_managers_of_removed_hubs(&mut self, devices: &[nusb::DeviceInfo]) {
        let hubs = std::mem::take(&mut self.hubs);
        for hub in hubs {
            let still_present = devices.iter().any(|device| {
                device.vendor_id() == ODYSSEY_USB_VENDOR_ID
                    && ProductId::from_u16(device.product_id()) == Some(ProductId::Mux)
                    && device.id() == hub.info.id()
            });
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

    /// Forgets handlers whose task has finished, so a stale entry does not block a unit that
    /// reconnects (e.g. after DFU). Runs before each check for new connections.
    async fn forget_finished_handlers(&self) {
        let mut handles = self.device_handles.lock().await;
        let finished: Vec<DeviceAddress> = handles
            .iter()
            .filter(|(_, device)| device.task.is_finished())
            .map(|(uuid, _)| *uuid)
            .collect();
        for uuid in finished {
            info!("Device {:02x?} task finished, cleaning up", uuid);
            if let Some(device) = handles.remove(&uuid) {
                device.task.abort();
                info!("Removed finished device handler for {:02x?}", uuid);
            }
            self.context
                .direct_usb_handler_uuids
                .lock()
                .await
                .remove(&uuid);
        }
    }

    /// Starts a task for a dongle unless one is already running for it.
    ///
    /// The task also opens the connection. A dongle that never answers, or whose connection
    /// panics, then costs only its own task and not the scan that finds every other device.
    fn on_hub_device(&mut self, dev_info: &nusb::DeviceInfo) {
        let existing = self
            .hubs
            .iter()
            .position(|hub| hub.info.id() == dev_info.id());
        if let Some(index) = existing {
            if !self.hubs[index].task.is_finished() {
                trace!("Hub already being managed, skipping: {:?}", dev_info.id());
                return;
            }
            // The task finished. Dropping it lets the dongle get a fresh one.
            let finished = self.hubs.remove(index).task.now_or_never();
            if let Some(Err(error)) = finished {
                error!("Dongle task failed, starting it again: {error}");
            }
        }

        info!("Attempting to connect to hub/dongle device");
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(serve_dongle(
            MuxDevice::connect_usb(dev_info.clone()),
            dev_info.serial_number().unwrap_or("unknown").to_owned(),
            self.context.clone(),
            Arc::clone(&self.device_handles),
            shutdown_rx,
        ));
        self.hubs.push(RunningHub {
            info: dev_info.clone(),
            task,
            shutdown,
        });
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
                    let task = tokio::spawn(HubManager::serve(HubManagerInit {
                        hub,
                        serial: format!("SIM-{}", odyssey_sim::uuid_text::format(&dongle.uuid)),
                        context: self.context.clone(),
                        device_handles: Arc::clone(&self.device_handles),
                        shutdown: shutdown_rx,
                    }));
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
                Some(uuid) => self
                    .device_handles
                    .lock()
                    .await
                    .get(uuid)
                    .is_some_and(|device| !device.task.is_finished()),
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
/// A dongle outside the protocol range is only listed. Its update goes through the stock
/// bootloader, which needs no protocol traffic.
async fn serve_dongle(
    connect: impl Future<Output = odyssey_usb::Result<Session<MuxDevice>>>,
    serial: String,
    context: DeviceTaskContext,
    device_handles: DeviceHandles,
    mut shutdown: oneshot::Receiver<()>,
) {
    let connect = async {
        tokio::pin!(connect);
        if let Ok(session) = tokio::time::timeout(SLOW_CONNECT, &mut connect).await {
            return session;
        }
        warn!("Dongle {serial} has not connected after {SLOW_CONNECT:?}, still waiting");
        connect.await
    };
    let session = tokio::select! {
        biased;
        _ = &mut shutdown => return,
        session = connect => session,
    };
    let state = match session {
        Ok(Session::Ready { device, .. } | Session::UpdateOnly { device, .. }) => {
            info!("Connected dongle {serial}");
            if let Err(e) = device.subscribe_device_list().await {
                error!("Failed to subscribe to device list: {e}");
                return;
            }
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
        Ok(Session::UpdateRequired | Session::DfuOnly { .. }) => DongleState::UpdateRequired,
        Ok(Session::DesktopUpdateRequired) => DongleState::DesktopUpdateRequired,
        Err(e) => {
            warn!("Failed to connect to USB hub device: {e}");
            return;
        }
    };
    warn!("Dongle {serial} is {state:?}; listing it without talking to it");
    list_unserved_dongle(context, serial, state, shutdown).await;
}

/// Sleeps until the next periodic scan, or less if the OS reports a USB device arriving or
/// leaving.
async fn wait_for_next_scan(hotplug: Option<&mut Pin<Box<HotplugWatch>>>) {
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
    fn log_scan(&mut self, devices: &[nusb::DeviceInfo]) {
        let ids: Vec<_> = devices.iter().map(nusb::DeviceInfo::id).collect();
        if ids == self.logged_device_ids {
            tracing::trace!("USB scan: {} device(s), unchanged", devices.len());
            return;
        }
        self.logged_device_ids = ids;
        tracing::info!("USB scan: {} device(s) enumerated", devices.len());
        for dev in devices {
            tracing::info!(
                "USB scan entry: id={:?} VID={:04x} PID={:04x} serial={:?}",
                dev.id(),
                dev.vendor_id(),
                dev.product_id(),
                dev.serial_number()
            );
            tracing::debug!("USB scan entry full: {:?}", dev);
        }
    }
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use arc_swap::ArcSwap;
    use arrayvec::ArrayVec;
    use odyssey_sim::{
        Command, DONGLE_UUID, Simulator, Target, UNIT_UUID, accessory_uuid, dongle_uuid, unit_uuid,
    };
    use tokio::sync::RwLock;

    use super::*;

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
            Arc::new(ArcSwap::from_pointee(ArrayVec::default())),
            crate::screen_group_store::ScreenGroupStore::default(),
            Arc::new(Mutex::new(HashMap::default())),
            Arc::new(RwLock::new(HashMap::default())),
            Arc::new(RwLock::new(HashMap::default())),
            broadcast::channel(16).0,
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
        DeviceTaskContext {
            message_channel,
            screen_calibrations: Arc::new(ArcSwap::from_pointee(ArrayVec::default())),
            screen_groups: crate::screen_group_store::ScreenGroupStore::default(),
            device_offsets: Arc::default(),
            zero_bases: Arc::default(),
            device_shot_delays: Arc::default(),
            shot_delay_watch: Arc::default(),
            event_sender: broadcast::channel(16).0,
            direct_usb_handler_uuids: Arc::default(),
            bond_names: Arc::default(),
            screens_dir: None,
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
                simulator.connect_dongle(DONGLE_UUID),
                "serial".to_owned(),
                context(message_channel),
                Arc::default(),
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

    #[tokio::test(start_paused = true)]
    async fn a_dongle_that_never_answers_is_given_up_when_it_is_unplugged() {
        let (message_channel, mut messages) = mpsc::channel(1);
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(serve_dongle(
            std::future::pending(),
            "serial".to_owned(),
            context(message_channel),
            Arc::default(),
            shutdown_rx,
        ));
        sleep(SLOW_CONNECT * 2).await;
        assert!(!task.is_finished(), "a slow dongle may still connect");
        shutdown.send(()).expect("the task waits for the dongle");
        task.await.expect("the task ends");
        assert!(messages.recv().await.is_none(), "it was never listed");
    }

    #[tokio::test]
    async fn a_simulated_marker_board_pairs_through_the_dongle_and_lights_on_demand() {
        use odyssey_hub_common::accessory::{AccessoryInfo, AccessoryRadio, AccessoryType};

        use crate::accessories::{AccessoryRadios, MarkerDemand, accessory_manager};

        const SCREEN: u8 = 2;
        let board = accessory_uuid(0);
        let simulator = Simulator::new();
        let control = simulator.handle();
        let (message_channel, mut messages) = mpsc::channel(64);
        let events = broadcast::channel(16).0;
        let manager = tokio::spawn(device_tasks(
            message_channel,
            Arc::new(ArcSwap::from_pointee(ArrayVec::default())),
            crate::screen_group_store::ScreenGroupStore::default(),
            Arc::new(Mutex::new(HashMap::default())),
            Arc::new(RwLock::new(HashMap::default())),
            Arc::new(RwLock::new(HashMap::default())),
            events.clone(),
            Simulation {
                simulator: Some(simulator),
                discovery: false,
            },
        ));
        control
            .execute(Command::DongleUsb { plugged: true })
            .await
            .unwrap();
        control
            .execute(Command::MarkerPairing { uuid: board })
            .await
            .unwrap();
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
        let accessories = tokio::spawn(accessory_manager(
            events,
            info,
            broadcast::channel(16).0,
            crate::device_list::DeviceList::default(),
            Arc::default(),
            demand.subscribe(),
            dongles,
            radios.clone(),
            commands,
            false,
            tokio_util::sync::CancellationToken::new(),
        ));
        let mut nearby = radios.snapshots.subscribe();
        tokio::time::timeout(
            Duration::from_secs(5),
            nearby.wait_for(|radios| {
                radios
                    .iter()
                    .any(|radio| radio.nearby.iter().any(|found| found.address == board))
            }),
        )
        .await
        .expect("the dongle finds the board")
        .unwrap();

        let info = AccessoryInfo {
            screen_id: Some(SCREEN),
            radio,
            ..AccessoryInfo::with_defaults("Board", AccessoryType::MarkerControlBoard)
        };
        radios.enroll(board, info.clone()).await.unwrap();
        configured.send_replace([(board, info)].into());
        let mut state = control.subscribe();
        for expected in [true, false] {
            let held = expected.then(|| demand.acquire(Some(SCREEN)));
            tokio::time::timeout(
                Duration::from_secs(5),
                state.wait_for(|state| state.accessory(board).unwrap().lit == expected),
            )
            .await
            .expect("the board follows the demand")
            .unwrap();
            drop(held);
        }
        accessories.abort();
        manager.abort();
    }
}
