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
//!   some screen demands it ([`MarkerDemand`]). It starts again whenever the
//!   configuration or the radio changes.
//! - A one-shot session runs a single operation: enroll, reset a marker's mode,
//!   or update a marker over the air (`ota.rs`). It stops the resident session,
//!   and starts once the address is free. A second request for the same address
//!   while one is parked or running is refused. Afterwards the resident session
//!   comes back.
//! - Some one-shot sessions only read a marker's version. Those give way to a
//!   request.
//!
//! `plan.rs` decides all of this, without any I/O. The manager here has the
//! tasks and channels.

mod native;
mod ota;
mod plan;
mod transport;

use std::collections::HashMap;
use std::fmt::Display;
use std::time::Duration;

use btleplug::platform::Peripheral;
use futures::{FutureExt as _, Stream, StreamExt as _};
use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::{
    AccessoryInfo, AccessoryInfoMap, AccessoryMap, AccessoryProblem, AccessoryRadio,
    AccessoryRadioInfo, AccessoryType, DiscoveredAccessory, MarkerUpdateStep,
};
use odyssey_hub_common::device::DfuMode;
use odyssey_hub_common::dongle::DongleState;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, ImpactEvent};
use odyssey_protocol::{accessory as wire, marker_control};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::{self, JoinError, JoinHandle, JoinSet};
use tokio::time::{self, Instant};
use tokio_stream::wrappers::WatchStream;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument as _, warn};
use uuid::Uuid;

use self::plan::{Address, Plan, Start, Step, Work, empty_radio};
use self::transport::{Link, LinkPurpose, RadioBackend};
use crate::device_list::DeviceList;
use crate::dongle_list::DongleList;
use crate::log_spans;

const MANTIS_SHOT_MARKER: u8 = wire::MANTIS_SHOT_MARKER;
const ACCESSORY_IMPACT_TIMESTAMP: u32 = u32::MAX;
const MARKER_RENEW_INTERVAL: Duration = Duration::from_millis(marker_control::RENEW_MILLIS);
/// Wait after a failed session, doubling up to [`SESSION_RETRY_MAX`] while the failures continue.
const SESSION_RETRY_MIN: Duration = Duration::from_secs(2);
const SESSION_RETRY_MAX: Duration = Duration::from_secs(15);
pub(crate) type MarkerDemandCounts = [usize; ScreenId::COUNT];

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

    pub(crate) fn acquire(&self, screen_id: Option<ScreenId>) -> MarkerDemandGuard {
        self.0.send_modify(|counts| {
            for (screen, count) in counts.iter_mut().enumerate() {
                if screen_id.is_none_or(|id| id.index() == screen) {
                    *count += 1;
                }
            }
        });
        MarkerDemandGuard(self.0.clone(), screen_id)
    }
}

#[derive(Debug)]
pub(crate) struct MarkerDemandGuard(watch::Sender<MarkerDemandCounts>, Option<ScreenId>);

impl Drop for MarkerDemandGuard {
    fn drop(&mut self) {
        self.0.send_modify(|counts| {
            for (screen, count) in counts.iter_mut().enumerate() {
                if self.1.is_none_or(|id| id.index() == screen) {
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
    MarkerOta {
        desktop_version: semver::Version,
        progress: ota::Progress,
        /// Told how an update ended that worked. The reply has what went wrong.
        outcome: oneshot::Sender<MarkerUpdateStep>,
    },
}

/// Why a marker board didn't do what it was asked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MarkerRequestError {
    NotConfigured,
    NotMarker,
    Failed(AccessoryProblem),
}

pub(crate) struct OneShotCommand {
    address: Address,
    info: AccessoryInfo,
    request: OneShot,
}

/// `reply` is answered when the operation ends or cannot start.
struct OneShot {
    action: OneShotAction,
    reply: oneshot::Sender<Result<AccessoryRadio, AccessoryProblem>>,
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
    ) -> Result<AccessoryRadio, AccessoryProblem> {
        self.one_shot(address, info, OneShotAction::Enroll).await
    }

    /// Connects to the saved radio, writes Mode=Auto and disconnects.
    pub(crate) async fn reset_marker_mode(
        &self,
        address: [u8; 6],
        configured: &AccessoryInfoMap,
    ) -> Result<(), MarkerRequestError> {
        let info = marker_board(address, configured)?;
        self.one_shot(address, info, OneShotAction::ResetMarkerMode)
            .await
            .map(|_| ())
            .map_err(MarkerRequestError::Failed)
    }

    /// Updates a configured marker over its saved radio.
    ///
    /// The stream ends once the marker has rebooted and reported the new version, or with the
    /// reason it did not. The update goes on when nobody reads the stream.
    pub(crate) async fn update_marker_ota(
        &self,
        address: [u8; 6],
        configured: &AccessoryInfoMap,
        desktop_version: semver::Version,
    ) -> Result<
        impl Stream<Item = Result<MarkerUpdateStep, AccessoryProblem>> + use<>,
        MarkerRequestError,
    > {
        let info = marker_board(address, configured)?;
        let (progress, steps) = watch::channel((0, 0));
        let (outcome, ended) = oneshot::channel();
        let action = OneShotAction::MarkerOta {
            desktop_version,
            progress,
            outcome,
        };
        let reply = self
            .request(address, info, action)
            .await
            .map_err(MarkerRequestError::Failed)?;
        let sending = WatchStream::from_changes(steps)
            .map(|(sent, total)| Ok(MarkerUpdateStep::Sending { sent, total }));
        let end = async {
            reply.await.map_err(|error| error.to_string())??;
            Ok(ended.await.map_err(|error| error.to_string())?)
        };
        Ok(sending.chain(end.into_stream()))
    }

    async fn one_shot(
        &self,
        address: [u8; 6],
        info: AccessoryInfo,
        action: OneShotAction,
    ) -> Result<AccessoryRadio, AccessoryProblem> {
        let reply = self.request(address, info, action).await?;
        reply.await.map_err(|error| error.to_string())?
    }

    /// Hands an operation to the manager, which answers when it ends or can't start.
    async fn request(
        &self,
        address: [u8; 6],
        info: AccessoryInfo,
        action: OneShotAction,
    ) -> Result<oneshot::Receiver<Result<AccessoryRadio, AccessoryProblem>>, AccessoryProblem> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send(OneShotCommand {
                address,
                info,
                request: OneShot { action, reply },
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok(response)
    }
}

/// The saved information of the marker board at `address`.
fn marker_board(
    address: Address,
    configured: &AccessoryInfoMap,
) -> Result<AccessoryInfo, MarkerRequestError> {
    let info = configured.get(&address);
    let info = info.ok_or(MarkerRequestError::NotConfigured)?;
    if info.ty != AccessoryType::MarkerControlBoard {
        return Err(MarkerRequestError::NotMarker);
    }
    Ok(info.clone())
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
    Enumerated(Result<Vec<RadioDescriptor>, AccessoryProblem>),
    Discovery {
        radio: AccessoryRadio,
        nearby: Vec<DiscoveredAccessory>,
    },
    Capabilities {
        radio: AccessoryRadio,
        capabilities: wire::Capabilities,
    },
    RadioProblem {
        radio: AccessoryRadio,
        problem: AccessoryProblem,
    },
    Connection {
        address: [u8; 6],
        generation: u64,
        status: SessionStatus,
    },
    MarkerUpdate {
        address: [u8; 6],
        status: MarkerUpdateStatus,
    },
}

/// Looks for accessories on one radio.
struct RadioWorker {
    /// Whether the radio could be used when this started.
    available: bool,
    backend: RadioBackend,
    /// Outlives a discovery task that failed, because running sessions still listen to it.
    nearby: watch::Sender<HashMap<[u8; 6], Peripheral>>,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

/// A running session task for one address.
struct Session {
    address: Address,
    generation: u64,
    stop: CancellationToken,
}

/// How far a session has come.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SessionStatus {
    Idle,
    /// Waits until the accessory shows up, without taking a place on the radio.
    Searching,
    Connecting,
    Connected,
    Failed(AccessoryProblem),
}

struct MarkerUpdateStatus {
    ota_version: Option<String>,
    /// Its firmware and Odyssey don't work together, apart from updates.
    problem: Option<AccessoryProblem>,
}

struct AccessoryManager {
    plan: Plan<OneShot>,
    radios: HashMap<AccessoryRadio, RadioWorker>,
    sessions: JoinSet<()>,
    running: HashMap<task::Id, Session>,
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
    let plan = Plan::new(info.borrow().clone(), *demand.borrow());
    let mut manager = AccessoryManager {
        plan,
        radios: HashMap::new(),
        sessions: JoinSet::new(),
        running: HashMap::new(),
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
    };
    manager.run().await;
    enumerator.abort();
    for session in manager.running.values() {
        session.stop.cancel();
    }
    for request in manager.plan.give_up() {
        let _ = request.reply.send(Err("Accessory manager stopped".into()));
    }
    while manager.sessions.join_next().await.is_some() {}
    for task in manager.retired {
        let _ = task.await;
    }
}

impl AccessoryManager {
    async fn run(&mut self) {
        loop {
            self.look_at_usb();
            self.retired.retain(|task| !task.is_finished());
            let now = Instant::now();
            for step in self.plan.steps(now) {
                self.take(step);
            }
            self.publish();
            let next_check = self.plan.next_check(now);
            tokio::select! {
                () = self.stop.cancelled() => break,
                changed = self.info.changed() => {
                    if changed.is_err() { break; }
                    self.plan.configure(self.info.borrow_and_update().clone());
                }
                changed = self.demand.changed() => {
                    if changed.is_err() { break; }
                    self.plan.demand(*self.demand.borrow_and_update());
                }
                Some(OneShotCommand { address, info, request }) = self.commands.recv() => {
                    if let Err(request) = self.plan.request(address, info, request) {
                        let error = "Accessory operation already in progress";
                        let _ = request.reply.send(Err(error.into()));
                    }
                }
                Some(event) = self.events.recv() => self.apply(event),
                Some(ended) = self.sessions.join_next_with_id() => self.ended(ended),
                () = time::sleep_until(next_check.unwrap_or(now)), if next_check.is_some() => {}
            }
        }
    }

    fn take(&mut self, step: Step<OneShot>) {
        match step {
            Step::Start(start) => self.start(start),
            Step::Stop { generation, .. } => {
                let mut running = self.running.values();
                if let Some(session) = running.find(|session| session.generation == generation) {
                    session.stop.cancel();
                }
            }
            Step::Refuse { request, problem } => {
                let _ = request.reply.send(Err(problem));
            }
        }
    }

    /// Notes that a session is over, however it ended.
    fn ended(&mut self, ended: Result<(task::Id, ()), JoinError>) {
        // What it still had to tell comes first.
        while let Ok(event) = self.events.try_recv() {
            self.apply(event);
        }
        let id = ended.map_or_else(
            |error| {
                warn!("An accessory session failed: {error}");
                error.id()
            },
            |(id, ())| id,
        );
        if let Some(session) = self.running.remove(&id) {
            self.plan.ended(session.address, session.generation);
        }
    }

    /// Tells the plan which versions boards have on USB.
    fn look_at_usb(&mut self) {
        for device in self.device_list.snapshot() {
            if device.dfu != DfuMode::Application {
                continue;
            }
            // Accessory addresses start with the most significant byte.
            let mut address = odyssey_protocol::control::ble_address(device.uuid);
            address.reverse();
            if let Some(version) = device.firmware_identity.known() {
                self.plan.seen_on_usb(address, version);
            }
        }
    }

    fn apply(&mut self, event: RadioEvent) {
        match event {
            RadioEvent::Enumerated(result) => {
                let (mut descriptors, problem) = match result {
                    Ok(descriptors) => (descriptors, None),
                    Err(problem) => (Vec::new(), Some(problem)),
                };
                let (ready_dongles, unusable_dongles): (Vec<_>, Vec<_>) =
                    self.dongle_list.snapshot().into_iter().partition(|dongle| {
                        self.dongle_list
                            .task_sender(&dongle.id)
                            .is_some_and(|sender| !sender.is_closed())
                    });
                let unusable_dongles = unusable_dongles.into_iter().map(|dongle| {
                    let problem = match dongle.state {
                        DongleState::Ready => None,
                        DongleState::UpdateRequired => Some(AccessoryProblem::DongleOutdated),
                        DongleState::DesktopUpdateRequired
                        | DongleState::NoUsbPermission
                        | DongleState::UsbInUse => Some(AccessoryProblem::DongleUnusable),
                    };
                    (dongle.id, problem)
                });
                if self
                    .plan
                    .enumerated(problem.clone(), unusable_dongles.collect())
                    && let Some(problem) = problem
                {
                    warn!("The computer's own Bluetooth can't be used: {problem}");
                }
                descriptors.extend(ready_dongles.into_iter().map(|dongle| RadioDescriptor {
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
                            &descriptor.radio == *radio && descriptor.available == worker.available
                        }) || worker.task.is_finished()
                    })
                    .map(|(radio, _)| radio.clone())
                    .collect();
                let mut replaced = HashMap::new();
                for radio in removed {
                    let problem = self.plan.remove_radio(&radio).and_then(|info| info.problem);
                    if let Some(worker) = self.radios.remove(&radio) {
                        worker.stop.cancel();
                        self.retired.push(worker.task);
                        replaced.insert(radio, (worker.available, worker.nearby, problem));
                    }
                }
                for descriptor in descriptors {
                    if let Some(info) = self.plan.radio_mut(&descriptor.radio) {
                        info.is_default = descriptor.is_default;
                        continue;
                    }
                    let stop = self.stop.child_token();
                    // A worker that failed starts again. What was wrong counts until it gets further.
                    let (nearby, problem) = replaced
                        .remove(&descriptor.radio)
                        .filter(|(available, ..)| *available == descriptor.available)
                        .map_or_default(|(_, nearby, problem)| (nearby, problem));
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
                    info.problem = problem;
                    info.accessory_supported =
                        matches!(descriptor.backend, RadioBackend::Native(_));
                    self.plan.add_radio(info);
                    self.radios.insert(
                        descriptor.radio,
                        RadioWorker {
                            available: descriptor.available,
                            backend: descriptor.backend,
                            nearby,
                            stop,
                            task,
                        },
                    );
                }
            }
            RadioEvent::Discovery { radio, mut nearby } => {
                if let Some(info) = self.plan.radio_mut(&radio) {
                    nearby.sort_by_key(|item| item.address);
                    info.nearby = nearby;
                    info.problem = None;
                }
            }
            RadioEvent::Capabilities {
                radio,
                capabilities,
            } => {
                if let Some(info) = self.plan.radio_mut(&radio) {
                    info.accessory_supported = true;
                    info.capacity = Some(u32::from(capabilities.total_capacity));
                    info.accessory_capacity = Some(u32::from(capabilities.accessory_capacity));
                    info.connected_accessories = u32::from(capabilities.connected_accessories);
                    info.connecting_accessories = u32::from(capabilities.connecting_accessories);
                    info.connected_trackers = u32::from(capabilities.connected_trackers);
                    info.problem = None;
                }
            }
            RadioEvent::RadioProblem { radio, problem } => {
                if let Some(info) = self.plan.radio_mut(&radio) {
                    info.problem = Some(problem);
                }
            }
            RadioEvent::Connection {
                address,
                generation,
                status,
            } => {
                self.plan.reported(address, generation, status);
            }
            RadioEvent::MarkerUpdate { address, status } => {
                self.plan.marker_updated(address, status);
            }
        }
    }

    fn start(&mut self, start: Start<OneShot>) {
        let Start {
            address,
            generation,
            info,
            radio,
            work,
        } = start;
        let worker = self
            .radios
            .get(&radio)
            .expect("the plan has the radios that have a worker");
        let stop = self.stop.child_token();
        let context = SessionContext {
            address,
            generation,
            info,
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
        let work = async move {
            match work {
                Work::Resident => context.run().await,
                Work::VersionCheck => {
                    let result = context.marker_version().await;
                    tracing::info!(?address, ?result, "Marker version check finished");
                }
                Work::Requested(OneShot { action, reply }) => {
                    let result = match action {
                        OneShotAction::Enroll => context.enroll().await,
                        OneShotAction::ResetMarkerMode => context.reset_marker_mode().await,
                        OneShotAction::MarkerOta {
                            desktop_version,
                            progress,
                            outcome,
                        } => context
                            .marker_ota_update(&desktop_version, &progress)
                            .await
                            .map(|step| {
                                let _ = outcome.send(step);
                            }),
                    };
                    tracing::info!(?address, ?result, "Accessory one-shot finished");
                    let _ = reply.send(result.map(|()| radio));
                }
            }
        };
        let task = self
            .sessions
            .spawn(work.instrument(log_spans::accessory(address)));
        self.running.insert(
            task.id(),
            Session {
                address,
                generation,
                stop,
            },
        );
    }

    fn publish(&self) {
        let (radios, map) = self.plan.published();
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
    async fn report(&self, status: SessionStatus) {
        let _ = self
            .updates
            .send(RadioEvent::Connection {
                address: self.address,
                generation: self.generation,
                status,
            })
            .await;
    }

    /// Connects to the marker, runs [`ota::update`] and disconnects.
    async fn marker_ota_update(
        mut self,
        desktop_version: &semver::Version,
        progress: &ota::Progress,
    ) -> Result<MarkerUpdateStep, AccessoryProblem> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker OTA canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.report(SessionStatus::Connecting).await;
        if let Err(error) = link.connect(&self.info, LinkPurpose::Update).await {
            let _ = link.disconnect().await;
            return Err(error);
        }
        // A radio that goes away doesn't end the update, which connects again by itself.
        let result = tokio::select! {
            () = self.shutdown.cancelled() => Err("Marker OTA canceled".into()),
            result = ota::update(&mut link, &self.info, desktop_version, progress) => result,
        };
        if result.is_ok() {
            self.report_marker_update(&link).await;
        }
        self.end(&mut link).await;
        result
    }

    /// Connects once, reads the marker's Hello version through an OTA query and disconnects.
    async fn marker_version(mut self) -> Result<(), AccessoryProblem> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker version read canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Marker version read canceled".into()),
            result = async {
                link.connect(&self.info, LinkPurpose::Update).await?;
                ota::read_status(&mut link).await?;
                Ok(())
            } => result,
        };
        self.report_marker_update(&link).await;
        let _ = link.disconnect().await;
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
    async fn enroll(mut self) -> Result<(), AccessoryProblem> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Accessory enrollment canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.report(SessionStatus::Connecting).await;
        let marker = self.info.ty == AccessoryType::MarkerControlBoard;
        let saved = self.info_watch.borrow().clone();
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Accessory enrollment canceled".into()),
            result = async {
                if marker {
                    link.make_room(&saved).await?;
                }
                link.connect(&self.info, LinkPurpose::Enroll).await
            } => result,
        };
        self.end(&mut link).await;
        result
    }

    /// Disconnects once the work on `link` is done. A failure here doesn't undo that work.
    async fn end(&self, link: &mut Link) {
        if let Err(error) = link.disconnect().await {
            tracing::warn!(address = ?self.address, %error, "Could not disconnect the accessory");
        }
    }

    async fn reset_marker_mode(mut self) -> Result<(), AccessoryProblem> {
        let mut link = tokio::select! {
            () = self.stop.cancelled() => return Err("Marker mode reset canceled".into()),
            link = self.backend.link(self.address, &mut self.nearby) => link?,
        };
        self.report(SessionStatus::Connecting).await;
        let result = tokio::select! {
            () = self.stop.cancelled() => Err("Marker mode reset canceled".into()),
            result = async {
                link.connect(&self.info, LinkPurpose::Use).await?;
                link.marker_mode(marker_control::Mode::Auto).await
            } => result,
        };
        self.report_marker_update(&link).await;
        self.end(&mut link).await;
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
                self.report(SessionStatus::Idle).await;
                tokio::select! {
                    () = self.stop.cancelled() => return,
                    _ = self.info_watch.changed() => {},
                    _ = self.demand.changed() => {},
                }
                continue;
            }
            self.report(SessionStatus::Searching).await;
            let mut unwanted = std::pin::pin!(self.unwanted());
            let link = tokio::select! {
                () = self.stop.cancelled() => return,
                () = &mut unwanted => continue,
                link = self.backend.link(self.address, &mut self.nearby) => link,
            };
            let result = match link {
                Ok(mut link) => {
                    self.report(SessionStatus::Connecting).await;
                    let setup = tokio::select! {
                        () = self.stop.cancelled() => Ok(false),
                        () = &mut unwanted => Ok(false),
                        result = link.connect(&self.info, LinkPurpose::Use) => result.map(|()| true),
                    };
                    if marker {
                        self.report_marker_update(&link).await;
                    }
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
                    let disconnected = link.disconnect().await;
                    result.and(disconnected)
                }
                Err(error) => Err(error),
            };
            let failed = result.is_err();
            let mut pause = SESSION_RETRY_MIN;
            if let Err(error) = result {
                tracing::warn!(?self.address, %error, "Accessory session failed");
                self.report(SessionStatus::Failed(error)).await;
                pause = retry;
                retry = (retry * 2).min(SESSION_RETRY_MAX);
            } else {
                self.report(SessionStatus::Idle).await;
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

    async fn connected(&mut self, link: &mut Link) -> Result<(), AccessoryProblem> {
        let marker = self.info.ty == AccessoryType::MarkerControlBoard;
        if marker {
            link.marker_demand(true).await?;
        }
        self.report(SessionStatus::Connected).await;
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
    timed(Duration::from_secs(8), "Bluetooth operation", future).await
}

/// Waits for `future` for at most `limit`. `what` says in the error what took too long.
async fn timed<T>(
    limit: Duration,
    what: &str,
    future: impl Future<Output = Result<T, impl Display>>,
) -> Result<T, String> {
    time::timeout(limit, future)
        .await
        .map_err(|_elapsed| format!("{what} timed out"))?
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
        .and_then(|screen| demand.get(screen.index()))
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
mod tests;
