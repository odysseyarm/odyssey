//! Decides which session each accessory gets, and what clients see of the radios.
//!
//! [`Plan`] has no tasks, channels or clock. The manager tells it what happened, does what
//! [`Plan::steps`] returns, and asks again after every change and at [`Plan::next_check`].

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use odyssey_hub_common::accessory::{
    AccessoryConnectionInfo, AccessoryConnectionState, AccessoryInfo, AccessoryInfoMap,
    AccessoryMap, AccessoryRadio, AccessoryRadioInfo, AccessoryType,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use tokio::time::Instant;

use super::{MarkerDemandCounts, MarkerUpdateStatus, SessionStatus, marker_active};

/// First wait before a marker whose version is unknown is asked for it again. Each check holds the
/// radio for up to 10 s when the marker is off, so the wait doubles up to [`CHECK_RETRY_MAX`].
const CHECK_RETRY: Duration = Duration::from_secs(10);
const CHECK_RETRY_MAX: Duration = Duration::from_secs(300);
const RADIO_UNAVAILABLE: &str =
    "Selected accessory radio unavailable or accessory capability not supported";

pub(super) type Address = [u8; 6];

/// What a session runs for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Work<R> {
    /// Keeps the accessory connected while it is configured. The only kind that ends for being
    /// out of step with the configuration.
    Resident,
    /// Reads the version of a marker board. The plan starts these itself, and they give way to a
    /// request.
    VersionCheck,
    /// Somebody asked for it and waits for the answer.
    Requested(R),
}

/// What the manager has to do.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step<R> {
    Start(Start<R>),
    /// Ask this session to end. [`Plan::ended`] has to follow once it has disconnected.
    Stop {
        address: Address,
        generation: u64,
    },
    /// The request can't start.
    Refuse {
        request: R,
        error: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Start<R> {
    pub(super) address: Address,
    /// Tells this session from earlier ones with the same accessory.
    pub(super) generation: u64,
    pub(super) info: AccessoryInfo,
    pub(super) radio: AccessoryRadio,
    pub(super) work: Work<R>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Resident,
    VersionCheck,
    Requested,
}

impl<R> Work<R> {
    const fn kind(&self) -> Kind {
        match self {
            Self::Resident => Kind::Resident,
            Self::VersionCheck => Kind::VersionCheck,
            Self::Requested(_) => Kind::Requested,
        }
    }
}

struct Session {
    radio: AccessoryRadio,
    kind: Kind,
    generation: u64,
    info: AccessoryInfo,
    /// It was asked to end.
    stopping: bool,
    /// The last one it reported.
    status: Option<SessionStatus>,
}

/// Everything about one address. It has at most one session, and at most one more that starts when
/// that one has ended.
struct Place<R> {
    session: Option<Session>,
    parked: Option<(AccessoryInfo, Work<R>)>,
}

impl<R> Default for Place<R> {
    fn default() -> Self {
        Self {
            session: None,
            parked: None,
        }
    }
}

impl<R> Place<R> {
    /// Whether a requested operation is parked or running.
    fn has_request(&self) -> bool {
        let parked = self.parked.as_ref().map(|(_, work)| work.kind());
        let running = self.session.as_ref().map(|session| session.kind);
        [parked, running].contains(&Some(Kind::Requested))
    }
}

/// When a marker may be asked for its version again, and the wait that set that time.
struct Check {
    due: Instant,
    wait: Duration,
}

/// `R` is what the manager needs to carry out a request and to answer it.
pub(super) struct Plan<R> {
    configured: AccessoryInfoMap,
    demand: MarkerDemandCounts,
    radios: HashMap<AccessoryRadio, AccessoryRadioInfo>,
    /// Why the host's own Bluetooth can't be used.
    native_error: Option<String>,
    places: BTreeMap<Address, Place<R>>,
    generation: u64,
    marker_updates: HashMap<Address, MarkerUpdateStatus>,
    checks: HashMap<Address, Check>,
    /// The version each configured board last had on USB.
    usb_versions: HashMap<Address, FirmwareVersion>,
}

impl<R> Plan<R> {
    pub(super) fn new(configured: AccessoryInfoMap, demand: MarkerDemandCounts) -> Self {
        Self {
            configured,
            demand,
            radios: HashMap::new(),
            native_error: None,
            places: BTreeMap::new(),
            generation: 0,
            marker_updates: HashMap::new(),
            checks: HashMap::new(),
            usb_versions: HashMap::new(),
        }
    }

    pub(super) fn configure(&mut self, configured: AccessoryInfoMap) {
        self.checks
            .retain(|address, _| configured.contains_key(address));
        self.marker_updates
            .retain(|address, _| configured.contains_key(address));
        self.usb_versions
            .retain(|address, _| configured.contains_key(address));
        for (address, place) in &mut self.places {
            let outdated = |(info, work): &mut (AccessoryInfo, Work<R>)| {
                work.kind() == Kind::VersionCheck && configured.get(address) != Some(info)
            };
            place.parked.take_if(outdated);
        }
        self.configured = configured;
    }

    pub(super) fn demand(&mut self, demand: MarkerDemandCounts) {
        self.demand = demand;
    }

    /// Returns whether that is news.
    pub(super) fn set_native_error(&mut self, error: Option<String>) -> bool {
        let changed = self.native_error != error;
        self.native_error = error;
        changed
    }

    pub(super) fn add_radio(&mut self, radio: AccessoryRadioInfo) {
        self.radios.insert(radio.radio.clone(), radio);
    }

    pub(super) fn remove_radio(&mut self, radio: &AccessoryRadio) {
        self.radios.remove(radio);
    }

    pub(super) fn radio_mut(&mut self, radio: &AccessoryRadio) -> Option<&mut AccessoryRadioInfo> {
        self.radios.get_mut(radio)
    }

    /// Runs `request` once the address is free. Gives it back if another one is parked or running
    /// there.
    pub(super) fn request(
        &mut self,
        address: Address,
        info: AccessoryInfo,
        request: R,
    ) -> Result<(), R> {
        let place = self.places.entry(address).or_default();
        if place.has_request() {
            return Err(request);
        }
        place.parked = Some((info, Work::Requested(request)));
        Ok(())
    }

    /// A session tells how far it has come.
    pub(super) fn reported(&mut self, address: Address, generation: u64, status: SessionStatus) {
        if let Some(session) = self.session_mut(address, generation) {
            session.status = Some(status);
        }
    }

    /// A session is over, and its connection with it.
    pub(super) fn ended(&mut self, address: Address, generation: u64) {
        if self.session_mut(address, generation).is_some()
            && let Some(place) = self.places.get_mut(&address)
        {
            place.session = None;
        }
    }

    fn session_mut(&mut self, address: Address, generation: u64) -> Option<&mut Session> {
        self.places
            .get_mut(&address)?
            .session
            .as_mut()
            .filter(|session| session.generation == generation)
    }

    pub(super) fn marker_updated(&mut self, address: Address, status: MarkerUpdateStatus) {
        if self.configured.contains_key(&address) {
            self.marker_updates.insert(address, status);
        }
    }

    /// USB shows a board with this version. If it had another one there before, the version it had
    /// over the radio is forgotten, so that it is read again.
    ///
    /// Only a change on USB counts. The USB list can be behind for a moment after an update over
    /// the radio.
    pub(super) fn seen_on_usb(&mut self, address: Address, version: FirmwareVersion) {
        if !self.configured.contains_key(&address)
            || self.usb_versions.insert(address, version) == Some(version)
        {
            return;
        }
        let replaced = self
            .marker_updates
            .get(&address)
            .and_then(|status| status.ota_version.as_ref())
            .is_some_and(|known| *known != version.to_string());
        if replaced {
            self.marker_updates.remove(&address);
            self.checks.remove(&address);
        }
    }

    /// What there is to do at `now`.
    pub(super) fn steps(&mut self, now: Instant) -> Vec<Step<R>> {
        let mut steps = Vec::new();
        self.stop_outdated(&mut steps);
        self.start_parked(&mut steps);
        let mut addresses: Vec<_> = self.configured.keys().copied().collect();
        addresses.sort_unstable();
        for address in addresses {
            let info = self.configured[&address].clone();
            let busy = self.places.contains_key(&address);
            if self.check_is_due(address, &info, now) {
                self.note_check(address, now);
                if !busy {
                    self.start(address, info, Work::VersionCheck, &mut steps);
                } else if let Some(place) = self.places.get_mut(&address)
                    && place.parked.is_none()
                    && let Some(session) = place.session.as_mut()
                    && session.kind == Kind::Resident
                {
                    // An idle session makes room for the check, and comes back after it.
                    place.parked = Some((info, Work::VersionCheck));
                    stop(address, session, &mut steps);
                }
            } else if !busy {
                self.start(address, info, Work::Resident, &mut steps);
            }
        }
        steps
    }

    /// When to ask for [`steps`](Self::steps) again if nothing changes before.
    pub(super) fn next_check(&self, now: Instant) -> Option<Instant> {
        // One that is overdue waits for something else to change, such as its radio.
        let waiting = self.checks.values().map(|check| check.due);
        waiting.filter(|due| *due > now).min()
    }

    /// Forgets everything and returns the requests that never started.
    pub(super) fn give_up(&mut self) -> Vec<R> {
        std::mem::take(&mut self.places)
            .into_values()
            .filter_map(|place| match place.parked? {
                (_, Work::Requested(request)) => Some(request),
                (_, Work::Resident | Work::VersionCheck) => None,
            })
            .collect()
    }

    /// Stops the sessions that the configuration, their radio or a parked one asks to end.
    fn stop_outdated(&mut self, steps: &mut Vec<Step<R>>) {
        for (&address, place) in &mut self.places {
            let Some(session) = place.session.as_mut() else {
                continue;
            };
            let radio = self.radios.get(&session.radio);
            let fits = session.kind != Kind::Resident
                || self.configured.get(&address).is_some_and(|info| {
                    info.ty == session.info.ty
                        && match &info.radio {
                            AccessoryRadio::System => radio.is_some_and(|radio| radio.is_default),
                            radio => *radio == session.radio,
                        }
                });
            let has_radio = radio.is_some_and(|radio| radio.available);
            if !fits || !has_radio || place.parked.is_some() {
                stop(address, session, steps);
            }
        }
        self.places
            .retain(|_, place| place.session.is_some() || place.parked.is_some());
    }

    fn start_parked(&mut self, steps: &mut Vec<Step<R>>) {
        let ready: Vec<_> = self
            .places
            .iter_mut()
            .filter(|(_, place)| place.session.is_none())
            .filter_map(|(&address, place)| Some((address, place.parked.take()?)))
            .collect();
        for (address, (info, work)) in ready {
            self.start(address, info, work, steps);
        }
    }

    /// Whether to ask a marker for its version. One in use tells it by itself.
    fn check_is_due(&self, address: Address, info: &AccessoryInfo, now: Instant) -> bool {
        info.ty == AccessoryType::MarkerControlBoard
            && self.usable_radio(&info.radio).is_some()
            && self
                .marker_updates
                .get(&address)
                .is_none_or(|status| status.advice.is_some())
            && self
                .checks
                .get(&address)
                .is_none_or(|check| check.due <= now)
            && !marker_active(address, &self.configured, &self.demand)
    }

    fn note_check(&mut self, address: Address, now: Instant) {
        // A marker that has answered is in reach, so only an unheard one backs off.
        let wait = match self.checks.get(&address) {
            Some(check) if !self.marker_updates.contains_key(&address) => {
                (check.wait * 2).min(CHECK_RETRY_MAX)
            }
            _ => CHECK_RETRY,
        };
        let due = now + wait;
        self.checks.insert(address, Check { due, wait });
    }

    /// Starts `work` at an address without a session, or refuses it if its radio can't be used.
    fn start(
        &mut self,
        address: Address,
        info: AccessoryInfo,
        work: Work<R>,
        steps: &mut Vec<Step<R>>,
    ) {
        let Some(radio) = self.usable_radio(&info.radio).cloned() else {
            self.places.remove(&address);
            if let Work::Requested(request) = work {
                let error = self
                    .route(&info.radio)
                    .and_then(|radio| self.radios.get(radio)?.error.clone())
                    .unwrap_or_else(|| RADIO_UNAVAILABLE.into());
                steps.push(Step::Refuse { request, error });
            }
            return;
        };
        self.generation += 1;
        self.places.entry(address).or_default().session = Some(Session {
            radio: radio.clone(),
            kind: work.kind(),
            generation: self.generation,
            info: info.clone(),
            stopping: false,
            status: None,
        });
        steps.push(Step::Start(Start {
            address,
            generation: self.generation,
            info,
            radio,
            work,
        }));
    }

    /// The radio that `radio` stands for. `None` if there is no system radio.
    fn route<'a>(&'a self, radio: &'a AccessoryRadio) -> Option<&'a AccessoryRadio> {
        match radio {
            AccessoryRadio::System => self
                .radios
                .values()
                .find(|radio| radio.is_default)
                .map(|radio| &radio.radio),
            _ => Some(radio),
        }
    }

    fn usable_radio<'a>(&'a self, radio: &'a AccessoryRadio) -> Option<&'a AccessoryRadio> {
        let radio = self.radios.get(self.route(radio)?)?;
        (radio.available && radio.accessory_supported).then_some(&radio.radio)
    }

    /// The radios and accessories as clients see them.
    pub(super) fn published(&self) -> (Vec<AccessoryRadioInfo>, AccessoryMap) {
        let mut configured = self.configured.clone();
        for (&address, place) in &self.places {
            if let Some(session) = &place.session
                && session.kind != Kind::Resident
            {
                configured.insert(address, session.info.clone());
            }
        }
        let mut radios: Vec<_> = self.radios.values().cloned().collect();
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
            let route = self.route(&info.radio).unwrap_or(&info.radio);
            let index = radios
                .iter()
                .position(|radio| radio.radio == *route)
                .unwrap_or_else(|| {
                    radios.push(empty_radio(
                        route.clone(),
                        match route {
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
            let status = self
                .places
                .get(&address)
                .and_then(|place| place.session.as_ref())
                .filter(|session| session.radio == *route)
                .and_then(|session| session.status.as_ref());
            let marker = self.marker_updates.get(&address);
            let (state, error) = if !radio.available || !radio.accessory_supported {
                (
                    AccessoryConnectionState::RadioUnavailable,
                    Some(
                        radio
                            .error
                            .clone()
                            .unwrap_or_else(|| RADIO_UNAVAILABLE.into()),
                    ),
                )
            } else if let Some(advice) = marker.and_then(|status| status.advice) {
                (AccessoryConnectionState::Failed, Some(advice.into()))
            } else {
                status.unwrap_or(&SessionStatus::Idle).published()
            };
            if !matches!(radio.radio, AccessoryRadio::Dongle { .. }) {
                if state == AccessoryConnectionState::Connected {
                    radio.connected_accessories += 1;
                }
                if state == AccessoryConnectionState::Connecting
                    && status != Some(&SessionStatus::Searching)
                {
                    radio.connecting_accessories += 1;
                }
            }
            radio.connections.push(AccessoryConnectionInfo {
                address,
                state,
                error,
                firmware_version: marker.and_then(|status| status.ota_version.clone()),
            });
            if let Some(persisted) = self.configured.get(&address) {
                let connected = state == AccessoryConnectionState::Connected
                    && self.route(&persisted.radio) == Some(route)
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
        (radios, map)
    }
}

/// Asks `session` to end, once.
fn stop<R>(address: Address, session: &mut Session, steps: &mut Vec<Step<R>>) {
    if !std::mem::replace(&mut session.stopping, true) {
        steps.push(Step::Stop {
            address,
            generation: session.generation,
        });
    }
}

pub(super) fn empty_radio(radio: AccessoryRadio, name: String) -> AccessoryRadioInfo {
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

#[cfg(test)]
mod tests;
