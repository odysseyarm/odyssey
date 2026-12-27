//! Bluetooth accessories (markers, magazines, MantisX): radios, sessions and
//! one-shot operations.
//!
//! [`accessory_manager`] is one actor task that owns every radio and the state
//! of every accessory address. Nothing else touches a connection. Other code
//! sends it commands through [`AccessoryRadios`] and reads snapshots and events
//! from its watch and broadcast channels.
//!
//! A radio is the host's own Bluetooth adapter (enumerated by `native`) or an
//! Odyssey dongle from [`DongleList`]. `transport.rs` puts both behind
//! [`Link`], so the code here does not branch on which one carries a session.
//!
//! Each address has at most one session task:
//!
//! - The resident session ([`SessionContext::run`]) keeps a configured
//!   accessory connected and forwards its events. A marker only connects while
//!   some screen demands it ([`MarkerDemand`]). `reconcile` respawns it
//!   whenever the configuration or the radio changes.
//! - A one-shot session runs a single operation: enroll, reset a marker's mode,
//!   or update a marker over the air (`ota.rs`). The manager cancels the
//!   resident session, parks the request as `pending_one_shot`, and starts it
//!   once the address is free. A second request for the same address while one
//!   is parked or running is refused. Afterwards `reconcile` brings the
//!   resident session back.
//! - `reconcile` also starts one-shot sessions of its own, which read a marker's
//!   version. Those give way to a request.

mod native;
mod ota;
mod transport;

use std::collections::HashMap;
use std::fmt::Display;
use std::time::Duration;

use btleplug::platform::Peripheral;
use odyssey_hub_common::accessory::{
    AccessoryConnectionInfo, AccessoryConnectionState, AccessoryInfo, AccessoryInfoMap,
    AccessoryMap, AccessoryRadio, AccessoryRadioInfo, AccessoryType, DiscoveredAccessory,
};
use odyssey_hub_common::device::DfuMode;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, ImpactEvent};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_protocol::{accessory as wire, marker_control};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

use self::transport::{Link, RadioBackend};
use crate::device_list::DeviceList;
use crate::dongle_list::DongleList;

const MANTIS_SHOT_MARKER: u8 = wire::MANTIS_SHOT_MARKER;
const ACCESSORY_IMPACT_TIMESTAMP: u32 = u32::MAX;
const MARKER_RENEW_INTERVAL: Duration = Duration::from_millis(marker_control::RENEW_MILLIS);
/// First wait before a marker whose version is unknown is probed again. Each probe holds the
/// radio for up to 10 s when the marker is off, so the wait doubles up to [`PROBE_RETRY_MAX`].
const PROBE_RETRY: Duration = Duration::from_secs(10);
const PROBE_RETRY_MAX: Duration = Duration::from_secs(300);
/// Wait after a failed session, doubling up to [`SESSION_RETRY_MAX`] while the failures continue.
const SESSION_RETRY_MIN: Duration = Duration::from_secs(2);
const SESSION_RETRY_MAX: Duration = Duration::from_secs(15);
pub(crate) type MarkerDemandCounts = [usize; (odyssey_common::MAX_SCREEN_ID + 1) as usize];

#[derive(Clone)]
pub(crate) struct MarkerDemand(watch::Sender<MarkerDemandCounts>);

impl Default for MarkerDemand {
    fn default() -> Self {
        Self(watch::channel(MarkerDemandCounts::default()).0)
    }
}

impl MarkerDemand {
    pub(crate) fn subscribe(&self) -> watch::Receiver<MarkerDemandCounts> {
        self.0.subscribe()
    }

    pub(crate) fn acquire(&self, screen_id: Option<u8>) -> MarkerDemandGuard {
        self.0.send_modify(|counts| {
            for (screen, count) in counts.iter_mut().enumerate() {
                if screen_id.is_none_or(|id| usize::from(id) == screen) {
                    *count += 1;
                }
            }
        });
        MarkerDemandGuard(self.0.clone(), screen_id)
    }
}

pub(crate) struct MarkerDemandGuard(watch::Sender<MarkerDemandCounts>, Option<u8>);

impl Drop for MarkerDemandGuard {
    fn drop(&mut self) {
        self.0.send_modify(|counts| {
            for (screen, count) in counts.iter_mut().enumerate() {
                if self.1.is_none_or(|id| usize::from(id) == screen) {
                    *count -= 1;
                }
            }
        });
    }
}

/// What a one-shot session does, run by [`SessionContext`] on the address's
/// radio.
#[derive(Debug)]
enum OneShotAction {
    Enroll,
    ResetMarkerMode,
    /// Reads the firmware version a marker reports, so Desktop can tell whether an update applies.
    MarkerVersion,
    /// The marker update reports its outcome message through its own channel;
    /// the one-shot reply only carries the radio the operation ran on.
    MarkerOta {
        desktop_version: semver::Version,
        result: oneshot::Sender<Result<String, String>>,
    },
}

impl OneShotAction {
    const fn kind(&self) -> SessionKind {
        match self {
            Self::MarkerVersion => SessionKind::VersionCheck,
            Self::Enroll | Self::ResetMarkerMode | Self::MarkerOta { .. } => SessionKind::Requested,
        }
    }
}

/// Why a marker mode reset was refused before touching any radio.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ResetMarkerModeError {
    #[error("accessory is not configured")]
    NotConfigured,
    #[error("accessory is not a marker control board")]
    NotMarker,
    #[error("{0}")]
    Failed(String),
}

/// A one-shot request parked in [`AccessoryState`] until the address has no
/// session. `reply` is answered when the operation ends or cannot start.
pub(crate) struct OneShotCommand {
    address: [u8; 6],
    info: AccessoryInfo,
    action: OneShotAction,
    reply: oneshot::Sender<Result<AccessoryRadio, String>>,
}

#[derive(Clone)]
pub(crate) struct AccessoryRadios {
    pub(crate) snapshots: watch::Sender<Vec<AccessoryRadioInfo>>,
    commands: mpsc::Sender<OneShotCommand>,
}

impl AccessoryRadios {
    pub(crate) fn new() -> (Self, mpsc::Receiver<OneShotCommand>) {
        let (commands, receiver) = mpsc::channel(16);
        (
            Self {
                snapshots: watch::channel(Vec::new()).0,
                commands,
            },
            receiver,
        )
    }

    pub(crate) async fn enroll(
        &self,
        address: [u8; 6],
        info: AccessoryInfo,
    ) -> Result<AccessoryRadio, String> {
        self.one_shot(address, info, OneShotAction::Enroll).await
    }

    /// Connects to the saved radio, writes Mode=Auto and disconnects.
    pub(crate) async fn reset_marker_mode(
        &self,
        address: [u8; 6],
        configured: &AccessoryInfoMap,
    ) -> Result<(), ResetMarkerModeError> {
        let info = configured
            .get(&address)
            .ok_or(ResetMarkerModeError::NotConfigured)?;
        if info.ty != AccessoryType::MarkerControlBoard {
            return Err(ResetMarkerModeError::NotMarker);
        }
        self.one_shot(address, info.clone(), OneShotAction::ResetMarkerMode)
            .await
            .map(|_| ())
            .map_err(ResetMarkerModeError::Failed)
    }

    /// Updates a configured marker over its saved radio and returns the
    /// outcome message shown to the user.
    ///
    /// Resolves once the marker has rebooted and reported the new versions, or
    /// with the reason it did not.
    pub(crate) async fn update_marker_ota(
        &self,
        address: [u8; 6],
        configured: &AccessoryInfoMap,
        desktop_version: semver::Version,
    ) -> Result<String, String> {
        let info = configured
            .get(&address)
            .ok_or_else(|| "Marker is not configured".to_string())?;
        if info.ty != AccessoryType::MarkerControlBoard {
            return Err("Accessory is not a marker control board".into());
        }
        let (result, response) = oneshot::channel();
        self.one_shot(
            address,
            info.clone(),
            OneShotAction::MarkerOta {
                desktop_version,
                result,
            },
        )
        .await?;
        response.await.map_err(|error| error.to_string())?
    }
    async fn one_shot(
        &self,
        address: [u8; 6],
        info: AccessoryInfo,
        action: OneShotAction,
    ) -> Result<AccessoryRadio, String> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(OneShotCommand {
                address,
                info,
                action,
                reply,
            })
            .await
            .map_err(|e| e.to_string())?;
        response.await.map_err(|e| e.to_string())?
    }
}

#[derive(Clone)]
struct RadioDescriptor {
    radio: AccessoryRadio,
    name: String,
    is_default: bool,
    available: bool,
    backend: RadioBackend,
}

enum RadioEvent {
    Enumerated(Result<Vec<RadioDescriptor>, String>),
    Discovery {
        radio: AccessoryRadio,
        nearby: Vec<DiscoveredAccessory>,
    },
    Capabilities {
        radio: AccessoryRadio,
        capabilities: wire::Capabilities,
    },
    RadioError {
        radio: AccessoryRadio,
        error: String,
    },
    Connection {
        address: [u8; 6],
        generation: u64,
        state: AccessoryConnectionState,
        error: Option<String>,
        physical: bool,
    },
    MarkerUpdate {
        address: [u8; 6],
        status: MarkerUpdateStatus,
    },
}

struct RadioWorker {
    info: AccessoryRadioInfo,
    backend: RadioBackend,
    /// Outlives a discovery task that failed, because running sessions still listen to it.
    nearby: watch::Sender<HashMap<[u8; 6], Peripheral>>,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

/// What a session runs for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionKind {
    /// Keeps the accessory connected while it is configured. The only kind that `reconcile`
    /// ends for being out of step with the configuration.
    Resident,
    /// Reads the version of a marker board. `reconcile` starts these itself.
    VersionCheck,
    /// Somebody asked for it and waits for the answer.
    Requested,
}

/// A running session task for one address.
struct Session {
    radio: AccessoryRadio,
    kind: SessionKind,
    generation: u64,
    stop: CancellationToken,
    task: JoinHandle<()>,
    info: AccessoryInfo,
}

/// Everything the manager tracks for one address. `status` is the last
/// connection state the session reported, and is cleared when its session
/// is replaced.
#[derive(Default)]
struct AccessoryState {
    session: Option<Session>,
    status: Option<ConnectionStatus>,
    pending_one_shot: Option<OneShotCommand>,
}

impl AccessoryState {
    /// Whether a requested operation is parked or running.
    fn operation_in_progress(&self) -> bool {
        let parked = self.pending_one_shot.as_ref();
        let running = self.session.as_ref();
        [
            parked.map(|command| command.action.kind()),
            running.map(|session| session.kind),
        ]
        .contains(&Some(SessionKind::Requested))
    }
}

struct ConnectionStatus {
    state: AccessoryConnectionState,
    error: Option<String>,
    physical: bool,
}

struct MarkerUpdateStatus {
    ota_version: Option<String>,
    advice: Option<&'static str>,
}

struct AccessoryManager {
    radios: HashMap<AccessoryRadio, RadioWorker>,
    states: HashMap<[u8; 6], AccessoryState>,
    generation: u64,
    info: watch::Receiver<AccessoryInfoMap>,
    demand: watch::Receiver<MarkerDemandCounts>,
    handle: AccessoryRadios,
    commands: mpsc::Receiver<OneShotCommand>,
    events: mpsc::Receiver<RadioEvent>,
    updates: mpsc::Sender<RadioEvent>,
    event_tx: broadcast::Sender<Event>,
    map: watch::Sender<AccessoryMap>,
    device_list: DeviceList,
    dongle_list: DongleList,
    stop: CancellationToken,
    retired: Vec<JoinHandle<()>>,
    native_error: Option<String>,
    marker_updates: HashMap<[u8; 6], MarkerUpdateStatus>,
    probes: HashMap<[u8; 6], Probe>,
    /// The version each configured board last had on USB.
    usb_versions: HashMap<[u8; 6], FirmwareVersion>,
}

/// When a marker may be probed for its version again, and the wait that set that time.
struct Probe {
    due: Instant,
    wait: Duration,
}

#[expect(
    clippy::too_many_arguments,
    reason = "one handle per channel/list the manager owns; grouping would only rename them"
)]
pub(crate) async fn accessory_manager(
    event_tx: broadcast::Sender<Event>,
    info: watch::Receiver<AccessoryInfoMap>,
    map: watch::Sender<AccessoryMap>,
    device_list: DeviceList,
    demand: watch::Receiver<MarkerDemandCounts>,
    dongle_list: DongleList,
    handle: AccessoryRadios,
    commands: mpsc::Receiver<OneShotCommand>,
    native_enabled: bool,
    stop: CancellationToken,
) {
    let (updates, events) = mpsc::channel(256);
    let enumeration_stop = stop.clone();
    let enumeration_updates = updates.clone();
    let enumerator = tokio::spawn(async move {
        let mut poll = time::interval(Duration::from_secs(1));
        let mut native = None;
        loop {
            tokio::select! {
                () = enumeration_stop.cancelled() => break,
                _ = poll.tick() => {}
            }
            let result = if native_enabled {
                if native.is_none() {
                    match native::NativeManager::new().await {
                        Ok(manager) => native = Some(manager),
                        Err(error) => {
                            if enumeration_updates
                                .send(RadioEvent::Enumerated(Err(error)))
                                .await
                                .is_err()
                            {
                                break;
                            }
                            continue;
                        }
                    }
                }
                tokio::select! {
                    () = enumeration_stop.cancelled() => break,
                    result = native.as_ref().expect("initialized native manager").enumerate() => result,
                }
            } else {
                Ok(Vec::new())
            };
            if enumeration_updates
                .send(RadioEvent::Enumerated(result))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let mut manager = AccessoryManager {
        radios: HashMap::new(),
        states: HashMap::new(),
        generation: 0,
        info,
        demand,
        handle,
        commands,
        events,
        updates,
        event_tx,
        map,
        device_list,
        dongle_list,
        stop,
        retired: Vec::new(),
        native_error: None,
        marker_updates: HashMap::new(),
        probes: HashMap::new(),
        usb_versions: HashMap::new(),
    };
    manager.run().await;
    enumerator.abort();
    for (_, state) in manager.states.drain() {
        if let Some(session) = state.session {
            session.stop.cancel();
            let _ = session.task.await;
        }
        if let Some(command) = state.pending_one_shot {
            let _ = command.reply.send(Err("Accessory manager stopped".into()));
        }
    }
    for task in manager.retired {
        let _ = task.await;
    }
}

impl AccessoryManager {
    async fn run(&mut self) {
        let mut poll = time::interval(Duration::from_millis(200));
        self.publish();
        loop {
            tokio::select! {
                () = self.stop.cancelled() => break,
                changed = self.info.changed() => if changed.is_err() { break; },
                changed = self.demand.changed() => if changed.is_err() { break; },
                command = self.commands.recv() => if let Some(command) = command {
                    let state = self.states.entry(command.address).or_default();
                    if state.operation_in_progress() {
                        let _ = command.reply.send(Err("Accessory operation already in progress".into()));
                    } else {
                        if let Some(session) = &state.session {
                            session.stop.cancel();
                        }
                        state.pending_one_shot = Some(command);
                    }
                },
                event = self.events.recv() => if let Some(event) = event { self.apply(event); },
                _ = poll.tick() => {}
            }
            self.reconcile();
            self.publish();
        }
    }

    fn apply(&mut self, event: RadioEvent) {
        match event {
            RadioEvent::Enumerated(result) => {
                let mut descriptors = match result {
                    Ok(descriptors) => {
                        self.native_error = None;
                        descriptors
                    }
                    Err(error) => {
                        if self.native_error.as_ref() != Some(&error) {
                            warn!("Native Bluetooth enumeration failed: {error}");
                        }
                        self.native_error = Some(error.clone());
                        for worker in self
                            .radios
                            .values_mut()
                            .filter(|r| !matches!(r.info.radio, AccessoryRadio::Dongle { .. }))
                        {
                            worker.info.error = Some(error.clone());
                            worker.info.available = false;
                        }
                        Vec::new()
                    }
                };
                let ready_dongles = self.dongle_list.snapshot().into_iter().filter(|dongle| {
                    self.dongle_list
                        .task_sender(&dongle.id)
                        .is_some_and(|sender| !sender.is_closed())
                });
                descriptors.extend(ready_dongles.map(|dongle| RadioDescriptor {
                    radio: AccessoryRadio::Dongle {
                        id: dongle.id.clone(),
                    },
                    name: format!("Odyssey dongle {}", dongle.id),
                    is_default: false,
                    available: true,
                    backend: RadioBackend::Dongle(self.dongle_list.clone(), dongle.id),
                }));
                let removed: Vec<_> = self
                    .radios
                    .iter()
                    .filter(|(radio, worker)| {
                        !descriptors.iter().any(|descriptor| {
                            &descriptor.radio == *radio
                                && descriptor.available == worker.info.available
                        }) || worker.task.is_finished()
                    })
                    .map(|(radio, _)| radio.clone())
                    .collect();
                let mut peripherals = HashMap::new();
                for radio in removed {
                    if let Some(worker) = self.radios.remove(&radio) {
                        worker.stop.cancel();
                        self.retired.push(worker.task);
                        peripherals.insert(radio, (worker.info.available, worker.nearby));
                    }
                }
                for descriptor in descriptors {
                    if let Some(worker) = self.radios.get_mut(&descriptor.radio) {
                        worker.info.is_default = descriptor.is_default;
                        continue;
                    }
                    let stop = self.stop.child_token();
                    let nearby = peripherals
                        .remove(&descriptor.radio)
                        .filter(|(available, _)| *available == descriptor.available)
                        .map_or_else(|| watch::Sender::new(HashMap::new()), |(_, nearby)| nearby);
                    let discovered = nearby.clone();
                    let backend = descriptor.backend.clone();
                    let updates = self.updates.clone();
                    let worker_stop = stop.clone();
                    let radio = descriptor.radio.clone();
                    let task = tokio::spawn(async move {
                        match backend {
                            RadioBackend::Native(native) => {
                                native::discover(native, radio, discovered, updates, worker_stop)
                                    .await;
                            }
                            RadioBackend::Dongle(list, id) => {
                                transport::discover_dongle(list, id, updates, worker_stop).await;
                            }
                        }
                    });
                    let mut info = empty_radio(descriptor.radio.clone(), descriptor.name);
                    info.is_default = descriptor.is_default;
                    info.available = descriptor.available;
                    info.accessory_supported =
                        matches!(descriptor.backend, RadioBackend::Native(_));
                    self.radios.insert(
                        descriptor.radio,
                        RadioWorker {
                            info,
                            backend: descriptor.backend,
                            nearby,
                            stop,
                            task,
                        },
                    );
                }
            }
            RadioEvent::Discovery { radio, mut nearby } => {
                if let Some(worker) = self.radios.get_mut(&radio) {
                    nearby.sort_by_key(|item| item.address);
                    worker.info.nearby = nearby;
                }
            }
            RadioEvent::Capabilities {
                radio,
                capabilities,
            } => {
                if let Some(worker) = self.radios.get_mut(&radio) {
                    worker.info.accessory_supported = true;
                    worker.info.capacity = Some(u32::from(capabilities.total_capacity));
                    worker.info.accessory_capacity =
                        Some(u32::from(capabilities.accessory_capacity));
                    worker.info.connected_accessories =
                        u32::from(capabilities.connected_accessories);
                    worker.info.connecting_accessories =
                        u32::from(capabilities.connecting_accessories);
                    worker.info.connected_trackers = u32::from(capabilities.connected_trackers);
                    worker.info.error = None;
                }
            }
            RadioEvent::RadioError { radio, error } => {
                if let Some(worker) = self.radios.get_mut(&radio) {
                    worker.info.error = Some(error);
                }
            }
            RadioEvent::Connection {
                address,
                generation,
                state: connection_state,
                error,
                physical,
            } => {
                if let Some(accessory) = self.states.get_mut(&address)
                    && accessory
                        .session
                        .as_ref()
                        .is_some_and(|session| session.generation == generation)
                {
                    accessory.status = Some(ConnectionStatus {
                        state: connection_state,
                        error,
                        physical,
                    });
                }
            }
            RadioEvent::MarkerUpdate { address, status } => {
                self.marker_updates.insert(address, status);
            }
        }
    }

    fn route(&self, radio: &AccessoryRadio) -> Option<AccessoryRadio> {
        match radio {
            AccessoryRadio::System => self
                .radios
                .values()
                .find(|worker| worker.info.is_default)
                .map(|worker| worker.info.radio.clone()),
            _ => Some(radio.clone()),
        }
    }

    /// Forgets the version a board had over the radio once USB shows it with another one, so that
    /// it is read again.
    ///
    /// Only a change on USB counts. The USB list can be behind for a moment after an update over
    /// the radio.
    fn forget_replaced_versions(&mut self, info: &AccessoryInfoMap) {
        self.usb_versions
            .retain(|address, _| info.contains_key(address));
        for device in self.device_list.snapshot() {
            // Accessory addresses start with the most significant byte.
            let mut address = odyssey_protocol::control::ble_address(device.uuid);
            address.reverse();
            let Some(version) = device
                .firmware_identity
                .known()
                .filter(|_| device.dfu == DfuMode::Application && info.contains_key(&address))
            else {
                continue;
            };
            if self.usb_versions.insert(address, version) == Some(version) {
                continue;
            }
            let replaced = self
                .marker_updates
                .get(&address)
                .and_then(|status| status.ota_version.as_ref())
                .is_some_and(|known| *known != version.to_string());
            if replaced {
                self.marker_updates.remove(&address);
                self.probes.remove(&address);
            }
        }
    }

    fn reconcile(&mut self) {
        let info = self.info.borrow().clone();
        self.forget_replaced_versions(&info);
        self.retired.retain(|task| !task.is_finished());
        self.states.retain(|address, state| {
            if state
                .session
                .as_ref()
                .is_some_and(|session| session.task.is_finished())
            {
                state.session = None;
                state.status = None;
            }
            if let Some(session) = state.session.as_ref() {
                let same = session.kind != SessionKind::Resident
                    || info.get(address).is_some_and(|info| {
                        info.ty == session.info.ty
                            && match &info.radio {
                                AccessoryRadio::System => self
                                    .radios
                                    .get(&session.radio)
                                    .is_some_and(|radio| radio.info.is_default),
                                radio => radio == &session.radio,
                            }
                    });
                if !same
                    || !self
                        .radios
                        .get(&session.radio)
                        .is_some_and(|radio| radio.info.available)
                    || state.pending_one_shot.is_some()
                {
                    session.stop.cancel();
                }
            }
            state.session.is_some() || state.pending_one_shot.is_some()
        });
        let ready: Vec<_> = self
            .states
            .iter()
            .filter_map(|(&address, state)| {
                (state.session.is_none() && state.pending_one_shot.is_some()).then_some(address)
            })
            .collect();
        for address in ready {
            let Some(command) = self
                .states
                .get_mut(&address)
                .and_then(|state| state.pending_one_shot.take())
            else {
                continue;
            };
            self.spawn(
                address,
                command.info.clone(),
                Some((command.action, command.reply)),
            );
        }
        self.probes.retain(|address, _| info.contains_key(address));
        self.marker_updates
            .retain(|address, _| info.contains_key(address));
        for (address, info) in info {
            let active = self
                .states
                .get(&address)
                .is_some_and(|state| state.session.is_some() || state.pending_one_shot.is_some());
            let radio_ready = self
                .route(&info.radio)
                .and_then(|radio| self.radios.get(&radio))
                .is_some_and(|worker| worker.info.available && worker.info.accessory_supported);
            let probe = info.ty == AccessoryType::MarkerControlBoard
                && radio_ready
                && self
                    .marker_updates
                    .get(&address)
                    .is_none_or(|status| status.advice.is_some())
                && self
                    .probes
                    .get(&address)
                    .is_none_or(|probe| probe.due <= Instant::now())
                && !marker_active(address, &self.info.borrow(), &self.demand.borrow());
            if probe {
                // A marker that has answered is in reach, so only an unheard one backs off.
                let wait = match self.probes.get(&address) {
                    Some(probe) if !self.marker_updates.contains_key(&address) => {
                        (probe.wait * 2).min(PROBE_RETRY_MAX)
                    }
                    _ => PROBE_RETRY,
                };
                let due = Instant::now() + wait;
                self.probes.insert(address, Probe { due, wait });
                let (reply, _unused) = oneshot::channel();
                // A parked command stops an idle session, then runs once the address is free.
                if active {
                    let state = self.states.entry(address).or_default();
                    if state.pending_one_shot.is_none()
                        && state
                            .session
                            .as_ref()
                            .is_some_and(|session| session.kind == SessionKind::Resident)
                    {
                        state.pending_one_shot = Some(OneShotCommand {
                            address,
                            info,
                            action: OneShotAction::MarkerVersion,
                            reply,
                        });
                    }
                } else {
                    self.spawn(address, info, Some((OneShotAction::MarkerVersion, reply)));
                }
            } else if !active {
                self.spawn(address, info, None);
            }
        }
    }

    fn spawn(
        &mut self,
        address: [u8; 6],
        info: AccessoryInfo,
        one_shot: Option<(
            OneShotAction,
            oneshot::Sender<Result<AccessoryRadio, String>>,
        )>,
    ) {
        let route = self.route(&info.radio);
        let worker = route
            .as_ref()
            .and_then(|radio| self.radios.get(radio))
            .filter(|worker| worker.info.available && worker.info.accessory_supported);
        let Some(worker) = worker else {
            if let Some((_, reply)) = one_shot {
                let error = route
                    .as_ref()
                    .and_then(|radio| self.radios.get(radio))
                    .and_then(|worker| worker.info.error.clone())
                    .unwrap_or_else(|| {
                        "Selected accessory radio unavailable or accessory capability not supported"
                            .into()
                    });
                let _ = reply.send(Err(error));
            }
            self.states.remove(&address);
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let kind = one_shot
            .as_ref()
            .map_or(SessionKind::Resident, |(action, _)| action.kind());
        let stop = self.stop.child_token();
        let context = SessionContext {
            address,
            generation,
            info: info.clone(),
            backend: worker.backend.clone(),
            nearby: worker.nearby.subscribe(),
            info_watch: self.info.clone(),
            demand: self.demand.clone(),
            updates: self.updates.clone(),
            event_tx: self.event_tx.clone(),
            device_list: self.device_list.clone(),
            stop: stop.clone(),
            shutdown: self.stop.clone(),
        };
        let enrolled_radio = worker.info.radio.clone();
        let task = tokio::spawn(async move {
            if let Some((action, reply)) = one_shot {
                let result = match action {
                    OneShotAction::Enroll => context.enroll().await,
                    OneShotAction::ResetMarkerMode => context.reset_marker_mode().await,
                    OneShotAction::MarkerVersion => context.marker_version().await,
                    OneShotAction::MarkerOta {
                        desktop_version,
                        result,
                    } => {
                        let update = context.marker_ota_update(&desktop_version).await;
                        let outer = update.as_ref().map(|_| ()).map_err(Clone::clone);
                        let _ = result.send(update);
                        outer
                    }
                };
                tracing::info!(?address, ?result, "Accessory one-shot finished");
                let _ = reply.send(result.map(|()| enrolled_radio));
            } else {
                context.run().await;
            }
        });
        let state = self.states.entry(address).or_default();
        state.status = None;
        state.session = Some(Session {
            radio: worker.info.radio.clone(),
            kind,
            generation,
            stop,
            task,
            info,
        });
    }

    fn publish(&self) {
        let mut configured = self.info.borrow().clone();
        for (&address, state) in &self.states {
            if let Some(session) = &state.session
                && session.kind != SessionKind::Resident
            {
                configured.insert(address, session.info.clone());
            }
        }
        let mut radios: Vec<_> = self
            .radios
            .values()
            .map(|worker| worker.info.clone())
            .collect();
        if !radios.iter().any(|radio| radio.is_default) {
            let mut system = empty_radio(
                AccessoryRadio::System,
                "System Bluetooth (unavailable)".into(),
            );
            system.error.clone_from(&self.native_error);
            radios.push(system);
        }
        for radio in &mut radios {
            radio.connections.clear();
            if !matches!(radio.radio, AccessoryRadio::Dongle { .. }) {
                radio.connected_accessories = 0;
                radio.connecting_accessories = 0;
            }
        }
        let mut map = AccessoryMap::new();
        for (&address, info) in &configured {
            let route = self
                .route(&info.radio)
                .unwrap_or_else(|| info.radio.clone());
            let index = radios
                .iter()
                .position(|radio| radio.radio == route)
                .unwrap_or_else(|| {
                    radios.push(empty_radio(
                        route.clone(),
                        match &route {
                            AccessoryRadio::System => "System Bluetooth (unavailable)".to_string(),
                            AccessoryRadio::Native { id } => {
                                format!("Bluetooth adapter {id} (unavailable)")
                            }
                            AccessoryRadio::Dongle { id } => {
                                format!("Odyssey dongle {id} (unavailable)")
                            }
                            AccessoryRadio::Unknown => "Unknown radio (unavailable)".to_string(),
                        },
                    ));
                    radios.len() - 1
                });
            let radio = &mut radios[index];
            if !radio.available && !matches!(route, AccessoryRadio::Dongle { .. }) {
                radio.error.clone_from(&self.native_error);
            }
            let status = self.states.get(&address).and_then(|accessory| {
                accessory
                    .session
                    .as_ref()
                    .is_some_and(|session| session.radio == route)
                    .then_some(accessory.status.as_ref())
                    .flatten()
            });
            let marker = self.marker_updates.get(&address);
            let (state, error, physical) = if !radio.available || !radio.accessory_supported {
                (AccessoryConnectionState::RadioUnavailable, radio.error.clone().or_else(|| Some("Selected accessory radio unavailable or accessory capability not supported".into())), false)
            } else if let Some(advice) = marker.and_then(|status| status.advice) {
                (AccessoryConnectionState::Failed, Some(advice.into()), false)
            } else if let Some(status) = status {
                (status.state, status.error.clone(), status.physical)
            } else {
                (AccessoryConnectionState::Idle, None, false)
            };
            if !matches!(radio.radio, AccessoryRadio::Dongle { .. }) {
                if state == AccessoryConnectionState::Connected {
                    radio.connected_accessories += 1;
                }
                if state == AccessoryConnectionState::Connecting && physical {
                    radio.connecting_accessories += 1;
                }
            }
            radio.connections.push(AccessoryConnectionInfo {
                address,
                state,
                error,
                firmware_version: marker.and_then(|status| status.ota_version.clone()),
            });
            if let Some(persisted) = self.info.borrow().get(&address) {
                let connected = state == AccessoryConnectionState::Connected
                    && self.route(&persisted.radio).as_ref() == Some(&route)
                    && persisted.ty == info.ty;
                map.insert(address, (persisted.clone(), connected));
            }
        }
        for radio in &mut radios {
            radio
                .connections
                .sort_by_key(|connection| connection.address);
        }
        radios.sort_by_key(|radio| format!("{:?}", radio.radio));
        self.handle.snapshots.send_if_modified(|previous| {
            if *previous == radios {
                false
            } else {
                *previous = radios;
                true
            }
        });
        self.map.send_if_modified(|previous| {
            let changed = *previous != map;
            *previous = map;
            changed
        });
    }
}

fn empty_radio(radio: AccessoryRadio, name: String) -> AccessoryRadioInfo {
    AccessoryRadioInfo {
        is_default: matches!(radio, AccessoryRadio::System),
        radio,
        name,
        available: false,
        accessory_supported: false,
        connected_accessories: 0,
        connecting_accessories: 0,
        connected_trackers: 0,
        capacity: None,
        accessory_capacity: None,
        connections: Vec::new(),
        nearby: Vec::new(),
        error: None,
    }
}

struct SessionContext {
    address: [u8; 6],
    generation: u64,
    info: AccessoryInfo,
    backend: RadioBackend,
    nearby: watch::Receiver<HashMap<[u8; 6], Peripheral>>,
    info_watch: watch::Receiver<AccessoryInfoMap>,
    demand: watch::Receiver<MarkerDemandCounts>,
    updates: mpsc::Sender<RadioEvent>,
    event_tx: broadcast::Sender<Event>,
    device_list: DeviceList,
    /// Ends this session, for example when its radio goes away.
    stop: CancellationToken,
    /// Ends every session, when the hub stops.
    shutdown: CancellationToken,
}

impl SessionContext {
    async fn state(&self, state: AccessoryConnectionState, error: Option<String>, physical: bool) {
        let _ = self
            .updates
            .send(RadioEvent::Connection {
                address: self.address,
                generation: self.generation,
                state,
                error,
                physical,
            })
            .await;
    }

    /// Connects to the marker, runs [`ota::update`] and disconnects.
    ///
    /// Connects with `enroll: false`, so this never pairs the marker.
    async fn marker_ota_update(
        mut self,
        desktop_version: &semver::Version,
    ) -> Result<String, String> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker OTA canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.state(AccessoryConnectionState::Connecting, None, true)
            .await;
        if let Err(error) = link.connect_for_update(&self.info).await {
            let _ = link.disconnect(false).await;
            return Err(format!(
                "Could not connect to marker over selected Bluetooth radio: {error}"
            ));
        }
        // A radio that goes away doesn't end the update, which connects again by itself.
        let result = tokio::select! {
            () = self.shutdown.cancelled() => Err("Marker OTA canceled".into()),
            result = ota::update(&mut link, &self.info, desktop_version) => result,
        };
        if result.is_ok() {
            self.report_marker_update(&link).await;
        }
        self.end(&link, false).await;
        result
    }

    /// Connects once, reads the marker's Hello version through an OTA query and disconnects.
    async fn marker_version(mut self) -> Result<(), String> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker version read canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Marker version read canceled".into()),
            result = async {
                link.connect_for_update(&self.info).await?;
                ota::read_status(&mut link).await.map(|_status| ())
            } => result,
        };
        self.report_marker_update(&link).await;
        let _ = link.disconnect(false).await;
        result
    }

    async fn report_marker_update(&self, link: &Link) {
        if let Some(status) = link.marker_update_status() {
            let _ = self
                .updates
                .send(RadioEvent::MarkerUpdate {
                    address: self.address,
                    status,
                })
                .await;
        }
    }
    async fn enroll(mut self) -> Result<(), String> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Accessory enrollment canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.state(AccessoryConnectionState::Connecting, None, true)
            .await;
        let marker = self.info.ty == AccessoryType::MarkerControlBoard;
        let saved = self.info_watch.borrow().clone();
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Accessory enrollment canceled".into()),
            result = async {
                if marker {
                    link.make_room(&saved).await?;
                }
                link.connect(&self.info, true).await
            } => result,
        };
        self.end(&link, marker).await;
        result
    }

    /// Disconnects once the work on `link` is done. A failure here doesn't undo that work.
    async fn end(&self, link: &Link, marker: bool) {
        if let Err(error) = link.disconnect(marker).await {
            tracing::warn!(address = ?self.address, %error, "Could not disconnect the accessory");
        }
    }

    async fn reset_marker_mode(mut self) -> Result<(), String> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker mode reset canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.state(AccessoryConnectionState::Connecting, None, true)
            .await;
        let mut connected = false;
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Marker mode reset canceled".into()),
            result = async {
                link.connect(&self.info, false).await?;
                connected = true;
                link.marker_mode(marker_control::Mode::Auto).await
            } => result,
        };
        self.report_marker_update(&link).await;
        self.end(&link, connected).await;
        result
    }

    /// Resolves once nothing asks for this marker board any more. Pends forever for other
    /// accessories.
    fn unwanted(&self) -> impl Future<Output = ()> + use<> {
        let address = self.address;
        let marker = self.info.ty == AccessoryType::MarkerControlBoard;
        let mut info = self.info_watch.clone();
        let mut demand = self.demand.clone();
        async move {
            while !marker
                || marker_active(
                    address,
                    &info.borrow_and_update(),
                    &demand.borrow_and_update(),
                )
            {
                let changed = tokio::select! {
                    changed = info.changed() => changed,
                    changed = demand.changed() => changed,
                };
                if changed.is_err() {
                    // The hub is shutting down and stops the session itself.
                    return std::future::pending().await;
                }
            }
        }
    }

    async fn run(mut self) {
        let mut retry = SESSION_RETRY_MIN;
        loop {
            if self.stop.is_cancelled() {
                return;
            }
            let marker = self.info.ty == AccessoryType::MarkerControlBoard;
            if marker
                && !marker_active(
                    self.address,
                    &self.info_watch.borrow(),
                    &self.demand.borrow(),
                )
            {
                self.state(AccessoryConnectionState::Idle, None, false)
                    .await;
                tokio::select! {
                    () = self.stop.cancelled() => return,
                    _ = self.info_watch.changed() => {},
                    _ = self.demand.changed() => {},
                }
                continue;
            }
            self.state(AccessoryConnectionState::Connecting, None, false)
                .await;
            let mut unwanted = std::pin::pin!(self.unwanted());
            let link = tokio::select! {
                () = self.stop.cancelled() => return,
                () = &mut unwanted => continue,
                link = self.backend.link(self.address, &mut self.nearby) => link,
            };
            let result = match link {
                Ok(mut link) => {
                    self.state(AccessoryConnectionState::Connecting, None, true)
                        .await;
                    let setup = tokio::select! {
                        () = self.stop.cancelled() => Ok(false),
                        () = &mut unwanted => Ok(false),
                        result = link.connect(&self.info, false) => result.map(|()| true),
                    };
                    if marker {
                        self.report_marker_update(&link).await;
                    }
                    let ready = matches!(setup, Ok(true));
                    let result = match setup {
                        Ok(true)
                            if !self.stop.is_cancelled()
                                && (!marker
                                    || marker_active(
                                        self.address,
                                        &self.info_watch.borrow(),
                                        &self.demand.borrow(),
                                    )) =>
                        {
                            retry = SESSION_RETRY_MIN;
                            self.connected(&mut link).await
                        }
                        Ok(_) => Ok(()),
                        Err(error) => Err(error),
                    };
                    let disconnected = link.disconnect(marker && ready).await;
                    result.and(disconnected)
                }
                Err(error) => Err(error),
            };
            let failed = result.is_err();
            let mut pause = SESSION_RETRY_MIN;
            if let Err(error) = result {
                tracing::warn!(?self.address, %error, "Accessory session failed");
                self.state(AccessoryConnectionState::Failed, Some(error), false)
                    .await;
                pause = retry;
                retry = (retry * 2).min(SESSION_RETRY_MAX);
            } else {
                self.state(AccessoryConnectionState::Idle, None, false)
                    .await;
            }
            tokio::select! {
                () = self.stop.cancelled() => return,
                _ = self.info_watch.changed() => retry = SESSION_RETRY_MIN,
                _ = self.demand.changed() => retry = SESSION_RETRY_MIN,
                () = self.backend.reappeared(self.address), if failed => retry = SESSION_RETRY_MIN,
                () = time::sleep(pause) => {}
            }
        }
    }

    async fn connected(&mut self, link: &mut Link) -> Result<(), String> {
        let marker = self.info.ty == AccessoryType::MarkerControlBoard;
        if marker {
            link.marker_demand(true).await?;
        }
        self.state(AccessoryConnectionState::Connected, None, true)
            .await;
        let mut renew = time::interval(MARKER_RENEW_INTERVAL);
        renew.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        renew.tick().await;
        if marker && link.marker_update_status().is_none() {
            // A dongle tells a board's version only along with its update status. A board that has
            // no updater refuses, and stays without a version.
            tokio::select! {
                () = self.stop.cancelled() => return Ok(()),
                _ = ota::read_status(link) => self.report_marker_update(link).await,
            }
        }
        let forwarder = ShotForwarder {
            device_list: self.device_list.clone(),
            event_tx: self.event_tx.clone(),
            info_watch: self.info_watch.clone(),
            id: self.address,
            ty: self.info.ty,
        };
        loop {
            tokio::select! {
                () = self.stop.cancelled() => return Ok(()),
                _ = self.demand.changed(), if marker => {
                    if !marker_active(self.address, &self.info_watch.borrow(), &self.demand.borrow()) { return Ok(()); }
                }
                _ = self.info_watch.changed() => {
                    if marker && !marker_active(self.address, &self.info_watch.borrow(), &self.demand.borrow()) { return Ok(()); }
                }
                _ = renew.tick(), if marker => link.marker_demand(true).await?,
                notification = link.notification(self.info.ty), if !marker => {
                    if forwarder.is_shot(&notification?) { forwarder.forward_impact(); }
                }
            }
        }
    }
}

async fn io<T>(future: impl Future<Output = Result<T, impl Display>>) -> Result<T, String> {
    time::timeout(Duration::from_secs(8), future)
        .await
        .map_err(|_elapsed| "Bluetooth operation timed out".to_string())?
        .map_err(|error| error.to_string())
}

fn detected_type(
    name: &str,
    services: &[Uuid],
    service_data: &HashMap<Uuid, Vec<u8>>,
) -> Option<AccessoryType> {
    if services.contains(&Uuid::from_bytes(marker_control::SERVICE_UUID))
        || service_data.contains_key(&Uuid::from_bytes(marker_control::SERVICE_UUID))
        || name.starts_with("Odyssey Marker")
    {
        Some(AccessoryType::MarkerControlBoard)
    } else if name.contains("Mantis")
        || services.contains(&Uuid::from_bytes(wire::MANTIS_SERVICE_UUID))
    {
        Some(AccessoryType::MantisX)
    } else if name.contains("DryFireMag")
        || services.contains(&Uuid::from_bytes(wire::NUS_SERVICE_UUID))
    {
        Some(AccessoryType::DryFireMag)
    } else {
        None
    }
}

fn marker_active(id: [u8; 6], info: &AccessoryInfoMap, demand: &MarkerDemandCounts) -> bool {
    info.get(&id)
        .filter(|info| info.ty == AccessoryType::MarkerControlBoard)
        .and_then(|info| info.screen_id)
        .and_then(|screen| demand.get(usize::from(screen)))
        .is_some_and(|count| *count > 0)
}

/// Turns one accessory's notifications into impact events on the device it is assigned to.
struct ShotForwarder {
    device_list: DeviceList,
    event_tx: broadcast::Sender<Event>,
    info_watch: watch::Receiver<AccessoryInfoMap>,
    id: [u8; 6],
    ty: AccessoryType,
}

impl ShotForwarder {
    fn is_shot(&self, value: &[u8]) -> bool {
        match self.ty {
            AccessoryType::DryFireMag => true,
            AccessoryType::MantisX => value == [MANTIS_SHOT_MARKER],
            AccessoryType::MarkerControlBoard | AccessoryType::Unknown => false,
        }
    }

    /// The device the accessory is assigned to hears the shot as an impact.
    fn forward_impact(&self) {
        let assignment = self
            .info_watch
            .borrow()
            .get(&self.id)
            .filter(|info| info.ty == self.ty)
            .and_then(|info| info.assignment);
        let Some(assignment) = assignment else {
            return;
        };
        let assignment_bytes = assignment.get().to_le_bytes();
        // The assignment is a device uuid in the low 6 bytes.
        let Some(&device_uuid) = assignment_bytes.first_chunk::<6>() else {
            return;
        };
        let Some(device) = self.device_list.find(device_uuid) else {
            return;
        };
        let impact = DeviceEventKind::ImpactEvent(ImpactEvent {
            timestamp: ACCESSORY_IMPACT_TIMESTAMP,
        });
        if let Err(e) = self
            .event_tx
            .send(Event::DeviceEvent(DeviceEvent(device, impact)))
        {
            warn!("accessory_manager: failed to forward impact event: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::{Device, DeviceGate, EventsTransport, Transport};

    use super::*;
    use crate::device_tasks::{DongleInfo, DongleState, DongleTaskMessage};

    /// A dongle "test" that is played by whoever reads the receiver.
    pub(super) fn listed_dongle() -> (DongleList, mpsc::Receiver<DongleTaskMessage>) {
        let list = DongleList::default();
        let (commands, incoming) = mpsc::channel(8);
        list.upsert(
            DongleInfo {
                id: "test".into(),
                protocol_version: [0; 3],
                firmware_version: [0; 3],
                firmware_identity: FirmwareVersion::default(),
                connected_devices: Vec::new(),
                bonded_devices: Vec::new(),
                state: DongleState::Ready,
            },
            commands,
        );
        (list, incoming)
    }

    /// The next accessory command the dongle gets. Event subscriptions before it are answered.
    pub(super) async fn next_command(
        incoming: &mut mpsc::Receiver<DongleTaskMessage>,
        events: &broadcast::Sender<wire::Event>,
    ) -> (
        wire::Command,
        oneshot::Sender<odyssey_usb::Result<wire::Reply>>,
    ) {
        loop {
            match incoming.recv().await.expect("the dongle stays listed") {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::Accessory { command, reply } => return (command, reply),
                _ => panic!("unexpected dongle request"),
            }
        }
    }

    fn manager_for_state_test(
        info: AccessoryInfoMap,
    ) -> (
        AccessoryManager,
        watch::Sender<AccessoryInfoMap>,
        MarkerDemand,
    ) {
        let (info_sender, info) = watch::channel(info);
        let demand = MarkerDemand::default();
        let (handle, commands) = AccessoryRadios::new();
        let (updates, events) = mpsc::channel(64);
        (
            AccessoryManager {
                radios: HashMap::new(),
                states: HashMap::new(),
                generation: 0,
                info,
                demand: demand.subscribe(),
                handle,
                commands,
                events,
                updates,
                event_tx: broadcast::channel(4).0,
                map: watch::Sender::default(),
                device_list: DeviceList::default(),
                dongle_list: DongleList::default(),
                stop: CancellationToken::new(),
                retired: Vec::new(),
                native_error: None,
                marker_updates: HashMap::new(),
                probes: HashMap::new(),
                usb_versions: HashMap::new(),
            },
            info_sender,
            demand,
        )
    }

    fn insert_state_radio(
        manager: &mut AccessoryManager,
        id: &str,
        default: bool,
    ) -> AccessoryRadio {
        let radio = AccessoryRadio::Native { id: id.into() };
        let mut info = empty_radio(radio.clone(), id.into());
        info.available = true;
        info.accessory_supported = true;
        info.is_default = default;
        let stop = manager.stop.child_token();
        manager.radios.insert(
            radio.clone(),
            RadioWorker {
                info,
                backend: RadioBackend::Dongle(DongleList::default(), id.into()),
                nearby: watch::Sender::new(HashMap::new()),
                task: tokio::spawn(stop.clone().cancelled_owned()),
                stop,
            },
        );
        radio
    }

    fn insert_state_session(
        manager: &mut AccessoryManager,
        address: [u8; 6],
        info: AccessoryInfo,
        radio: AccessoryRadio,
        state: AccessoryConnectionState,
    ) {
        manager.generation += 1;
        let generation = manager.generation;
        let stop = manager.stop.child_token();
        manager.states.entry(address).or_default().session = Some(Session {
            radio,
            kind: SessionKind::Resident,
            generation,
            task: tokio::spawn(stop.clone().cancelled_owned()),
            stop,
            info,
        });
        manager.apply(RadioEvent::Connection {
            address,
            generation,
            state,
            error: None,
            physical: true,
        });
    }

    #[tokio::test]
    async fn marker_update_advice_survives_disconnect_and_clears_after_update() {
        let address = [1; 6];
        let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let (mut manager, _, _) = manager_for_state_test(HashMap::from([(address, info)]));
        let radio = insert_state_radio(&mut manager, "test", true);
        for (advice, expected) in [
            (
                Some("Update marker board"),
                AccessoryConnectionState::Failed,
            ),
            (None, AccessoryConnectionState::Idle),
        ] {
            manager.apply(RadioEvent::MarkerUpdate {
                address,
                status: MarkerUpdateStatus {
                    ota_version: None,
                    advice,
                },
            });
            manager.publish();
            let snapshots = manager.handle.snapshots.borrow();
            let link = &snapshots
                .iter()
                .find(|info| info.radio == radio)
                .unwrap()
                .connections[0];
            assert_eq!(link.state, expected);
            assert_eq!(link.error.as_deref(), advice);
            assert!(!manager.map.borrow()[&address].1);
        }
        manager.stop.cancel();
    }

    #[tokio::test]
    async fn native_snapshots_count_live_and_pending_separately_without_seven_link_limit() {
        let (mut manager, info_sender, _demand) = manager_for_state_test(HashMap::new());
        let radio = insert_state_radio(&mut manager, "00:11:22:33:44:55", true);
        let mut configured = HashMap::new();
        for n in 0..10 {
            let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
            info.radio = radio.clone();
            configured.insert([n; 6], info.clone());
            insert_state_session(
                &mut manager,
                [n; 6],
                info,
                radio.clone(),
                if n < 8 {
                    AccessoryConnectionState::Connected
                } else {
                    AccessoryConnectionState::Connecting
                },
            );
        }
        info_sender.send_replace(configured);
        manager.publish();
        let snapshots = manager.handle.snapshots.borrow();
        let native = snapshots.iter().find(|info| info.radio == radio).unwrap();
        assert_eq!(
            (native.connected_accessories, native.connecting_accessories),
            (8, 2)
        );
        assert_eq!((native.capacity, native.accessory_capacity), (None, None));
        assert_eq!(
            manager
                .map
                .borrow()
                .values()
                .filter(|(_, connected)| *connected)
                .count(),
            8
        );
        manager.stop.cancel();
    }

    #[tokio::test]
    async fn duplicate_observations_have_one_owner_and_unplug_never_uses_default_radio() {
        let (mut manager, info_sender, _demand) = manager_for_state_test(HashMap::new());
        let first = insert_state_radio(&mut manager, "first", true);
        let assigned = insert_state_radio(&mut manager, "assigned", false);
        let seen = DiscoveredAccessory {
            address: [9; 6],
            name: "mag".into(),
            ty: AccessoryType::DryFireMag,
            pairing_window_expires_at_ms: None,
        };
        manager.apply(RadioEvent::Discovery {
            radio: first.clone(),
            nearby: vec![seen.clone()],
        });
        manager.apply(RadioEvent::Discovery {
            radio: assigned.clone(),
            nearby: vec![seen],
        });
        let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        info.radio = assigned.clone();
        info_sender.send_replace(HashMap::from([([9; 6], info.clone())]));
        insert_state_session(
            &mut manager,
            [9; 6],
            info.clone(),
            assigned.clone(),
            AccessoryConnectionState::Connected,
        );
        manager.publish();
        let snapshots = manager.handle.snapshots.borrow();
        assert_eq!(
            snapshots
                .iter()
                .find(|info| info.radio == first)
                .unwrap()
                .connected_accessories,
            0
        );
        assert_eq!(
            snapshots
                .iter()
                .find(|info| info.radio == assigned)
                .unwrap()
                .connected_accessories,
            1
        );
        assert_eq!(
            snapshots
                .iter()
                .filter(|radio| radio.nearby.iter().any(|item| item.address == [9; 6]))
                .count(),
            2
        );
        drop(snapshots);
        manager.radios.remove(&assigned).unwrap().stop.cancel();
        manager.reconcile();
        manager.publish();
        let snapshots = manager.handle.snapshots.borrow();
        let missing = snapshots
            .iter()
            .find(|radio| radio.radio == assigned)
            .unwrap();
        assert!(!missing.available);
        assert_eq!(
            missing.connections[0].state,
            AccessoryConnectionState::RadioUnavailable
        );
        assert_eq!(manager.map.borrow().get(&[9; 6]), Some(&(info, false)));
        let session = manager.states[&[9; 6]].session.as_ref().unwrap();
        assert!(session.stop.is_cancelled());
        assert_eq!(session.radio, assigned);
        manager.stop.cancel();
    }

    #[tokio::test]
    async fn marker_idle_uses_no_radio_and_demand_wakes_then_acknowledges_off_before_disconnect() {
        let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        info.radio = AccessoryRadio::Dongle { id: "test".into() };
        info.screen_id = Some(odyssey_common::MAX_SCREEN_ID);
        let (_info_sender, info_watch) = watch::channel(HashMap::from([([1; 6], info.clone())]));
        let demand = MarkerDemand::default();
        let (list, mut incoming) = listed_dongle();
        let (updates, mut states) = mpsc::channel(16);
        let stop = CancellationToken::new();
        let context = SessionContext {
            address: [1; 6],
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: demand.subscribe(),
            updates,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: stop.clone(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.run());
        let state = states.recv().await.unwrap();
        assert!(matches!(
            state,
            RadioEvent::Connection {
                state: AccessoryConnectionState::Idle,
                physical: false,
                ..
            }
        ));
        assert!(incoming.try_recv().is_err());
        let guard = demand.acquire(Some(odyssey_common::MAX_SCREEN_ID));
        let events = broadcast::channel(4).0;
        let subscription = time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        match subscription {
            DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                reply.send(Ok(events.subscribe())).unwrap();
            }
            _ => panic!("expected notification subscription"),
        }
        for expected in [
            wire::Command::Connect {
                address: [1; 6],
                profile: wire::Profile::MarkerControlBoard,
                enroll: false,
            },
            wire::Command::MarkerDemand {
                address: [1; 6],
                active: false,
            },
            wire::Command::MarkerDemand {
                address: [1; 6],
                active: true,
            },
        ] {
            let message = time::timeout(Duration::from_millis(500), incoming.recv())
                .await
                .unwrap()
                .unwrap();
            match message {
                DongleTaskMessage::Accessory { command, reply } => {
                    assert_eq!(command, expected);
                    reply.send(Ok(wire::Reply::Done())).unwrap();
                }
                _ => panic!("expected accessory command"),
            }
        }
        // A board without an updater doesn't tell its version, and stays connected.
        let message = time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        let DongleTaskMessage::MarkerOta { reply, .. } = message else {
            panic!("expected the version read");
        };
        let refusal = odyssey_usb::Error::Device(odyssey_protocol::v1::Error::Unsupported);
        reply.send(Err(refusal)).unwrap();
        drop(guard);
        for expected in [
            wire::Command::MarkerDemand {
                address: [1; 6],
                active: false,
            },
            wire::Command::Disconnect { address: [1; 6] },
        ] {
            let message = time::timeout(Duration::from_millis(500), incoming.recv())
                .await
                .unwrap()
                .unwrap();
            match message {
                DongleTaskMessage::Accessory { command, reply } => {
                    assert_eq!(command, expected);
                    reply.send(Ok(wire::Reply::Done())).unwrap();
                }
                _ => panic!("expected accessory command"),
            }
        }
        stop.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn reset_marker_mode_connects_writes_auto_acknowledged_then_disconnects() {
        let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        info.radio = AccessoryRadio::Dongle { id: "test".into() };
        let (list, mut incoming) = listed_dongle();
        let context = SessionContext {
            address: [1; 6],
            generation: 1,
            info: info.clone(),
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch: watch::channel(HashMap::from([([1; 6], info)])).1,
            demand: MarkerDemand::default().subscribe(),
            updates: mpsc::channel(16).0,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.reset_marker_mode());
        let events = broadcast::channel(4).0;
        match time::timeout(Duration::from_millis(500), incoming.recv())
            .await
            .unwrap()
            .unwrap()
        {
            DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                reply.send(Ok(events.subscribe())).unwrap();
            }
            _ => panic!("expected notification subscription"),
        }
        for expected in [
            wire::Command::Connect {
                address: [1; 6],
                profile: wire::Profile::MarkerControlBoard,
                enroll: false,
            },
            wire::Command::MarkerDemand {
                address: [1; 6],
                active: false,
            },
            wire::Command::MarkerMode {
                address: [1; 6],
                mode: marker_control::Mode::Auto,
            },
            wire::Command::MarkerDemand {
                address: [1; 6],
                active: false,
            },
            wire::Command::Disconnect { address: [1; 6] },
        ] {
            match time::timeout(Duration::from_millis(500), incoming.recv())
                .await
                .unwrap()
                .unwrap()
            {
                DongleTaskMessage::Accessory { command, reply } => {
                    assert_eq!(command, expected);
                    reply.send(Ok(wire::Reply::Done())).unwrap();
                }
                _ => panic!("expected accessory command"),
            }
        }
        task.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn version_probes_back_off_until_the_marker_answers() {
        let address = [1; 6];
        let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let (mut manager, info_sender, _demand) =
            manager_for_state_test(HashMap::from([(address, info)]));
        insert_state_radio(&mut manager, "test", true);
        for expected in [10, 20, 40, 80, 160, 300, 300] {
            manager.reconcile();
            let probe = &manager.probes[&address];
            assert_eq!(probe.wait.as_secs(), expected);
            time::sleep_until(probe.due).await;
        }
        manager.apply(RadioEvent::MarkerUpdate {
            address,
            status: MarkerUpdateStatus {
                ota_version: None,
                advice: Some("Update marker board"),
            },
        });
        manager.reconcile();
        assert_eq!(manager.probes[&address].wait, PROBE_RETRY);

        info_sender.send_replace(HashMap::new());
        manager.reconcile();
        assert!(manager.probes.is_empty());
        assert!(manager.marker_updates.is_empty());
        manager.stop.cancel();
    }

    #[tokio::test]
    async fn a_board_updated_over_usb_is_asked_for_its_version_again() {
        let mut board = Device {
            dfu: DfuMode::Application,
            firmware_identity: "0.1.3".parse().unwrap(),
            ..assigned_device()
        };
        let address = [0xC6, 5, 4, 3, 2, 1];
        let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let (mut manager, _info_sender, _demand) =
            manager_for_state_test(HashMap::from([(address, info)]));
        let reported = |version: &str| RadioEvent::MarkerUpdate {
            address,
            status: MarkerUpdateStatus {
                ota_version: Some(version.into()),
                advice: None,
            },
        };
        manager.apply(reported("0.1.3"));
        manager.device_list.upsert(board.clone(), None);
        manager.reconcile();
        assert!(manager.marker_updates.contains_key(&address));

        board.firmware_identity = "0.1.4".parse().unwrap();
        manager.device_list.upsert(board, None);
        manager.reconcile();
        assert!(!manager.marker_updates.contains_key(&address));

        // After an update over the radio, USB still shows the version before it for a moment.
        manager.apply(reported("0.1.5"));
        manager.reconcile();
        assert!(manager.marker_updates.contains_key(&address));
    }

    #[tokio::test(start_paused = true)]
    async fn a_board_in_use_over_a_dongle_reports_its_version() {
        let address = [1; 6];
        let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        info.radio = AccessoryRadio::Dongle { id: "test".into() };
        info.screen_id = Some(1);
        let (list, mut incoming) = listed_dongle();
        let demand = MarkerDemand::default();
        let _guard = demand.acquire(Some(1));
        let (_info_sender, info_watch) = watch::channel(HashMap::from([(address, info.clone())]));
        let (updates, mut reports) = mpsc::channel(64);
        let context = SessionContext {
            address,
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: demand.subscribe(),
            updates,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.run());
        let events = broadcast::channel(4).0;
        let mut lit = false;
        let dongle = async {
            loop {
                match incoming.recv().await.expect("the dongle stays listed") {
                    DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                        reply.send(Ok(events.subscribe())).unwrap();
                    }
                    DongleTaskMessage::Accessory { command, reply } => {
                        lit |= matches!(command, wire::Command::MarkerDemand { active: true, .. });
                        reply.send(Ok(wire::Reply::Done())).unwrap();
                    }
                    DongleTaskMessage::MarkerOta { reply, .. } => {
                        assert!(lit, "the version doesn't hold up the markers");
                        let answer = odyssey_protocol::v1::MarkerOtaReply {
                            status: Some([0; odyssey_protocol::ota::STATUS_LEN]),
                            max_frame: 20,
                            firmware_version: "0.1.4".parse().unwrap(),
                        };
                        reply.send(Ok(answer)).unwrap();
                    }
                    _ => panic!("unexpected dongle request"),
                }
            }
        };
        let version = async {
            loop {
                if let Some(RadioEvent::MarkerUpdate { status, .. }) = reports.recv().await {
                    return status.ota_version;
                }
            }
        };
        let version = tokio::select! {
            () = dongle => unreachable!(),
            version = time::timeout(Duration::from_secs(1), version) => version,
        };
        assert_eq!(version.expect("reported").as_deref(), Some("0.1.4"));
        task.abort();
    }

    #[tokio::test]
    async fn sessions_keep_hearing_a_scan_that_was_started_again() {
        let (mut manager, _info_sender, _demand) = manager_for_state_test(HashMap::new());
        let radio = AccessoryRadio::Native { id: "test".into() };
        // The dongle is not listed, so each scan ends right away.
        let descriptor = RadioDescriptor {
            radio: radio.clone(),
            name: "test".into(),
            is_default: true,
            available: true,
            backend: RadioBackend::Dongle(DongleList::default(), "test".into()),
        };
        manager.apply(RadioEvent::Enumerated(Ok(vec![descriptor.clone()])));
        let session = manager.radios[&radio].nearby.subscribe();
        while !manager.radios[&radio].task.is_finished() {
            tokio::task::yield_now().await;
        }
        manager.apply(RadioEvent::Enumerated(Ok(vec![descriptor.clone()])));
        assert!(!manager.radios[&radio].task.is_finished());
        assert!(session.same_channel(&manager.radios[&radio].nearby.subscribe()));

        // What the radio found before it was turned off is out of date.
        manager.apply(RadioEvent::Enumerated(Ok(vec![RadioDescriptor {
            available: false,
            ..descriptor
        }])));
        assert!(!session.same_channel(&manager.radios[&radio].nearby.subscribe()));
        manager.stop.cancel();
    }

    #[tokio::test(start_paused = true)]
    async fn only_losing_its_own_screen_stops_a_boards_connect() {
        let address = [1; 6];
        let mut info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        info.radio = AccessoryRadio::Dongle { id: "test".into() };
        info.screen_id = Some(1);
        let (list, mut incoming) = listed_dongle();
        let demand = MarkerDemand::default();
        let (_info_sender, info_watch) = watch::channel(HashMap::from([(address, info.clone())]));
        let stop = CancellationToken::new();
        let context = SessionContext {
            address,
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: demand.subscribe(),
            updates: mpsc::channel(64).0,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: stop.clone(),
            shutdown: CancellationToken::new(),
        };
        let own = demand.acquire(Some(1));
        let task = tokio::spawn(context.run());
        let events = broadcast::channel(4).0;
        let (command, _unanswered) = next_command(&mut incoming, &events).await;
        assert!(matches!(command, wire::Command::Connect { .. }));

        let other = demand.acquire(Some(0));
        time::sleep(Duration::from_secs(1)).await;
        let same_screen = demand.acquire(Some(1));
        time::sleep(Duration::from_secs(1)).await;
        drop((other, same_screen));
        time::sleep(Duration::from_secs(1)).await;
        assert!(incoming.try_recv().is_err(), "the connect goes on");

        drop(own);
        let (command, reply) = next_command(&mut incoming, &events).await;
        assert_eq!(command, wire::Command::Disconnect { address });
        stop.cancel();
        drop(reply);
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn shots_count_when_the_same_radio_is_saved_under_another_name() {
        let address = [1; 6];
        let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        info.assignment = std::num::NonZeroU64::new(u64::from_le_bytes([1, 2, 3, 4, 5, 6, 0, 0]));
        let mut saved = info.clone();
        saved.radio = AccessoryRadio::Native { id: "test".into() };
        let (_info_sender, info_watch) = watch::channel(HashMap::from([(address, saved)]));
        let (list, mut incoming) = listed_dongle();
        let device_list = DeviceList::default();
        device_list.upsert(assigned_device(), None);
        let (event_tx, mut impacts) = broadcast::channel(4);
        let stop = CancellationToken::new();
        let context = SessionContext {
            address,
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: MarkerDemand::default().subscribe(),
            updates: mpsc::channel(64).0,
            event_tx,
            device_list,
            stop: stop.clone(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.run());
        let events = broadcast::channel(4).0;
        let (_, reply) = next_command(&mut incoming, &events).await;
        reply.send(Ok(wire::Reply::Done())).unwrap();
        let profile = wire::Profile::DryFireMag;
        events
            .send(wire::Event::Connected { address, profile })
            .unwrap();
        events
            .send(wire::Event::Notification {
                address,
                profile,
                data: odyssey_protocol::List::default(),
            })
            .unwrap();
        let impact = time::timeout(Duration::from_secs(1), impacts.recv())
            .await
            .expect("the shot is forwarded")
            .unwrap();
        assert!(matches!(
            impact,
            Event::DeviceEvent(DeviceEvent(_, DeviceEventKind::ImpactEvent(_)))
        ));
        stop.cancel();
        let (command, reply) = next_command(&mut incoming, &events).await;
        assert_eq!(command, wire::Command::Disconnect { address });
        reply.send(Ok(wire::Reply::Done())).unwrap();
        task.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn an_accessory_that_paired_stays_paired_when_the_disconnect_fails() {
        let address = [1; 6];
        let info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        let (_info_sender, info_watch) = watch::channel(HashMap::new());
        let (list, mut incoming) = listed_dongle();
        let context = SessionContext {
            address,
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: MarkerDemand::default().subscribe(),
            updates: mpsc::channel(64).0,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: CancellationToken::new(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.enroll());
        let events = broadcast::channel(4).0;
        let (command, reply) = next_command(&mut incoming, &events).await;
        assert!(matches!(
            command,
            wire::Command::Connect { enroll: true, .. }
        ));
        reply.send(Ok(wire::Reply::Done())).unwrap();
        events
            .send(wire::Event::Connected {
                address,
                profile: wire::Profile::DryFireMag,
            })
            .unwrap();
        let (command, reply) = next_command(&mut incoming, &events).await;
        assert_eq!(command, wire::Command::Disconnect { address });
        reply
            .send(Err(odyssey_usb::Error::Accessory(
                wire::Error::NotConnected,
            )))
            .unwrap();
        task.await.unwrap().unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_replaces_a_running_version_check() {
        let address = [1; 6];
        let info = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let configured = HashMap::from([(address, info)]);
        let (mut manager, _info_sender, _demand) = manager_for_state_test(configured.clone());
        let radio = insert_state_radio(&mut manager, "test", true);
        let (list, mut incoming) = listed_dongle();
        manager.radios.get_mut(&radio).unwrap().backend = RadioBackend::Dongle(list, "test".into());
        let handle = manager.handle.clone();
        let stop = manager.stop.clone();
        let running = tokio::spawn(async move { manager.run().await });

        let events = broadcast::channel(4).0;
        // The board is off, so the check's connect gets no answer.
        let _unanswered = loop {
            match incoming.recv().await.unwrap() {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::Accessory { command, reply } => {
                    assert!(matches!(command, wire::Command::Connect { .. }));
                    break reply;
                }
                _ => panic!("unexpected dongle request"),
            }
        };
        let asked = Instant::now();
        let mut reset =
            tokio::spawn(async move { handle.reset_marker_mode(address, &configured).await });
        let mut sent = Vec::new();
        let result = loop {
            tokio::select! {
                result = &mut reset => break result.unwrap(),
                message = incoming.recv() => match message.unwrap() {
                    DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                        reply.send(Ok(events.subscribe())).unwrap();
                    }
                    DongleTaskMessage::Accessory { command, reply } => {
                        sent.push(command);
                        let _ = reply.send(Ok(wire::Reply::Done()));
                    }
                    _ => panic!("unexpected dongle request"),
                },
            }
        };
        assert_eq!(result, Ok(()));
        assert!(asked.elapsed() < Duration::from_secs(1), "the check stops");
        assert_eq!(sent[0], wire::Command::Disconnect { address });
        assert!(sent.contains(&wire::Command::MarkerMode {
            address,
            mode: marker_control::Mode::Auto,
        }));
        stop.cancel();
        running.await.unwrap();
    }

    /// Serves a dongle that cannot reach the accessory, until the next connect attempt fails.
    async fn fail_connect(
        incoming: &mut mpsc::Receiver<DongleTaskMessage>,
        events: &broadcast::Sender<wire::Event>,
    ) -> Instant {
        loop {
            match incoming.recv().await.expect("the session keeps running") {
                DongleTaskMessage::SubscribeAccessoryEvents { reply } => {
                    reply.send(Ok(events.subscribe())).unwrap();
                }
                DongleTaskMessage::Accessory {
                    command: wire::Command::Connect { .. },
                    reply,
                } => {
                    let _ = reply.send(Err(odyssey_usb::Error::Accessory(wire::Error::Timeout)));
                    return Instant::now();
                }
                DongleTaskMessage::Accessory { reply, .. } => {
                    let _ = reply.send(Ok(wire::Reply::Done()));
                }
                _ => panic!("unexpected dongle request"),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failing_sessions_back_off_until_the_accessory_advertises_again() {
        let address = [1; 6];
        let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        info.radio = AccessoryRadio::Dongle { id: "test".into() };
        let (list, mut incoming) = listed_dongle();
        let (_info_sender, info_watch) = watch::channel(HashMap::from([(address, info.clone())]));
        let demand = MarkerDemand::default();
        let stop = CancellationToken::new();
        let context = SessionContext {
            address,
            generation: 1,
            info,
            backend: RadioBackend::Dongle(list, "test".into()),
            nearby: watch::channel(HashMap::new()).1,
            info_watch,
            demand: demand.subscribe(),
            updates: mpsc::channel(16).0,
            event_tx: broadcast::channel(4).0,
            device_list: DeviceList::default(),
            stop: stop.clone(),
            shutdown: CancellationToken::new(),
        };
        let task = tokio::spawn(context.run());
        let events = broadcast::channel(4).0;
        let advertise = || {
            events
                .send(wire::Event::Discovered {
                    address,
                    profile: wire::Profile::DryFireMag,
                    name: odyssey_protocol::List::default(),
                })
                .unwrap();
        };

        let mut last = fail_connect(&mut incoming, &events).await;
        for expected in [2, 4, 8, 15, 15] {
            let next = fail_connect(&mut incoming, &events).await;
            assert_eq!((next - last).as_secs(), expected);
            last = next;
        }

        // It advertises throughout, so it is in reach and refusing: the wait stands.
        for _ in 0..14 {
            time::timeout(Duration::from_secs(1), fail_connect(&mut incoming, &events))
                .await
                .unwrap_err();
            advertise();
        }
        let next = fail_connect(&mut incoming, &events).await;
        assert_eq!((next - last).as_secs(), 15);

        time::timeout(Duration::from_secs(5), fail_connect(&mut incoming, &events))
            .await
            .unwrap_err();
        advertise();
        let returned = fail_connect(&mut incoming, &events).await;
        assert_eq!((returned - next).as_secs(), 5);
        let after = fail_connect(&mut incoming, &events).await;
        assert_eq!((after - returned).as_secs(), 2);

        stop.cancel();
        task.await.unwrap();
    }

    #[tokio::test]
    async fn reset_marker_mode_rejects_non_marker_and_unknown_without_queueing_radio_work() {
        let (radios, mut commands) = AccessoryRadios::new();
        let configured = AccessoryInfoMap::from([
            (
                [1; 6],
                AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag),
            ),
            (
                [2; 6],
                AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard),
            ),
        ]);
        assert_eq!(
            radios.reset_marker_mode([1; 6], &configured).await,
            Err(ResetMarkerModeError::NotMarker)
        );
        assert_eq!(
            radios.reset_marker_mode([3; 6], &configured).await,
            Err(ResetMarkerModeError::NotConfigured)
        );
        assert!(commands.try_recv().is_err());
        drop(commands);
        assert!(matches!(
            radios.reset_marker_mode([2; 6], &configured).await,
            Err(ResetMarkerModeError::Failed(_))
        ));
    }

    fn assigned_device() -> Device {
        Device {
            uuid: [1, 2, 3, 4, 5, 6],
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

    fn forwarder(ty: AccessoryType) -> ShotForwarder {
        let (event_tx, _) = broadcast::channel(4);
        let (_, info_watch) = watch::channel(AccessoryInfoMap::new());
        ShotForwarder {
            device_list: DeviceList::default(),
            event_tx,
            info_watch,
            id: [0; 6],
            ty,
        }
    }

    #[test]
    fn dry_fire_mag_notifies_on_every_shot_and_mantis_only_on_its_marker() {
        let dry_fire = forwarder(AccessoryType::DryFireMag);
        assert!(dry_fire.is_shot(&[]));
        assert!(dry_fire.is_shot(&[7, 7]));

        let mantis = forwarder(AccessoryType::MantisX);
        assert!(mantis.is_shot(&[MANTIS_SHOT_MARKER]));
        assert!(!mantis.is_shot(&[0]));
        assert!(!mantis.is_shot(&[MANTIS_SHOT_MARKER, 0]));
    }

    #[test]
    fn marker_board_notifications_are_not_impacts() {
        let marker = forwarder(AccessoryType::MarkerControlBoard);
        assert!(!marker.is_shot(&[]));
        assert!(!marker.is_shot(&[MANTIS_SHOT_MARKER]));
    }

    #[test]
    fn marker_demand_requires_screen_assignment_and_keeps_screen_groups_separate() {
        use odyssey_hub_common::accessory::AccessoryInfo;

        let demand = MarkerDemand::default();
        let counts = demand.subscribe();
        let last_screen = odyssey_common::MAX_SCREEN_ID;
        let scoped = demand.acquire(Some(last_screen));
        let mut board = AccessoryInfo::with_defaults("markers", AccessoryType::MarkerControlBoard);
        let mut info = AccessoryInfoMap::from([([1; 6], board.clone())]);
        assert!(!marker_active([1; 6], &info, &counts.borrow()));
        board.screen_id = Some(last_screen);
        info.insert([1; 6], board.clone());
        info.insert([2; 6], board);
        assert!(marker_active([1; 6], &info, &counts.borrow()));
        assert!(marker_active([2; 6], &info, &counts.borrow()));
        info.get_mut(&[2; 6]).unwrap().screen_id = Some(0);
        assert!(!marker_active([2; 6], &info, &counts.borrow()));
        let all = demand.acquire(None);
        assert!(marker_active([2; 6], &info, &counts.borrow()));
        drop(scoped);
        assert!(marker_active([1; 6], &info, &counts.borrow()));
        drop(all);
        assert!(!marker_active([1; 6], &info, &counts.borrow()));
        assert!(!marker_active([2; 6], &info, &counts.borrow()));
    }

    #[test]
    fn a_shot_becomes_an_impact_on_the_assigned_device() {
        let device_list = DeviceList::default();
        device_list.upsert(assigned_device(), None);

        let mut info = AccessoryInfo::with_defaults("mag", AccessoryType::DryFireMag);
        info.assignment = std::num::NonZeroU64::new(u64::from_le_bytes([1, 2, 3, 4, 5, 6, 0, 0]));
        let (_info_sender, info_watch) = watch::channel(HashMap::from([([0; 6], info)]));
        let (event_tx, mut events) = broadcast::channel(4);
        let forwarder = ShotForwarder {
            device_list,
            event_tx,
            info_watch,
            id: [0; 6],
            ty: AccessoryType::DryFireMag,
        };

        forwarder.forward_impact();

        let Ok(Event::DeviceEvent(DeviceEvent(device, DeviceEventKind::ImpactEvent(impact)))) =
            events.try_recv()
        else {
            panic!("expected an impact event");
        };
        assert_eq!(device.uuid, [1, 2, 3, 4, 5, 6]);
        assert_eq!(impact.timestamp, ACCESSORY_IMPACT_TIMESTAMP);
    }

    #[test]
    fn an_unassigned_accessory_forwards_nothing() {
        let forwarder = forwarder(AccessoryType::DryFireMag);
        let mut events = forwarder.event_tx.subscribe();
        forwarder.forward_impact();
        assert!(matches!(
            events.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}
