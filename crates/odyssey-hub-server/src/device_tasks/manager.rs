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
mod tests;
