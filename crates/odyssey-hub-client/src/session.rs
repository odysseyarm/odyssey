use std::collections::{HashMap, VecDeque};
use std::pin::pin;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use odyssey_hub_common::ScreenInfo;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use odyssey_hub_server_interface::Vector2;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use crate::client::{Client, ClientError, FailureReason};
use crate::tracking_history::TrackingHistory;

/// An impact timestamp that means the shot came from an accessory, which has no device clock.
const ACCESSORY_TIMESTAMP: u32 = u32::MAX;
/// More than the longest shot lookback, 1023 ms. A tracker makes an event for each motion message,
/// up to 1000 a second, and for each camera frame, 180 a second.
const HISTORY: usize = 2048;
/// An aim from longer ago or farther from a shot says nothing about it. Without an aim the hub
/// sends nothing, so the last one can be from any time.
const NEAREST_AIM: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_secs(1);

/// Odyssey Desktop on this computer, as a [`Session`] sees it.
///
/// Since: Unreleased.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Desktop {
    /// It isn't running. The session connects once it is.
    #[default]
    NotRunning,
    /// It is older than a call that the session needs. Ask the user to update it.
    TooOld,
    Connected,
}

/// Something that happened once.
///
/// Since: Unreleased.
#[derive(Debug, Clone, Copy)]
pub enum SessionEvent {
    /// The trigger of a device broke.
    Shot {
        device: [u8; 6],
        /// Where the device was aimed at that moment, not when the shot was reported. `None` if it
        /// wasn't aimed at a calibrated screen.
        aim: Option<TrackingEvent>,
    },
    /// This or another program zeroed the device, or reset its zero.
    Zeroed {
        device: [u8; 6],
        /// `false` leaves the zero as it was.
        worked: bool,
    },
    /// This or another program saved the zero of the device.
    ZeroSaved { device: [u8; 6], worked: bool },
    /// The battery level of a device.
    Battery {
        device: [u8; 6],
        percent: u8,
        charging: bool,
    },
}

/// A connection to Odyssey Desktop for a program with a loop, such as a game.
///
/// It connects in the background, and again whenever Odyssey Desktop restarts. Call
/// [`update`](Self::update) once per frame. Everything that the other methods return stays the same
/// until the next update. Dropping the session ends its thread and its connection.
///
/// Since: Unreleased.
#[derive(Debug)]
pub struct Session {
    inbox: Arc<Mutex<Inbox>>,
    requests: mpsc::UnboundedSender<Request>,
    /// Dropping it ends the thread.
    running: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,

    desktop: Desktop,
    devices: Arc<[Device]>,
    screens: Arc<[ScreenInfo]>,
    aims: HashMap<[u8; 6], TrackingEvent>,
    new_aims: HashMap<[u8; 6], VecDeque<TrackingEvent>>,
    dropped_aims: u64,
    events: VecDeque<SessionEvent>,
}

/// What the thread has for the next update.
#[derive(Debug, Default)]
struct Inbox {
    desktop: Desktop,
    devices: Arc<[Device]>,
    screens: Arc<[ScreenInfo]>,
    /// The newest aim of each device, and when it came.
    aims: HashMap<[u8; 6], (TrackingEvent, Instant)>,
    /// The aims since the last update, the oldest first.
    new_aims: HashMap<[u8; 6], VecDeque<TrackingEvent>>,
    dropped_aims: u64,
    events: VecDeque<SessionEvent>,
}

impl Inbox {
    fn add_aim(&mut self, device: [u8; 6], aim: TrackingEvent) {
        self.aims.insert(device, (aim, Instant::now()));
        let new = self.new_aims.entry(device).or_default();
        if new.len() == HISTORY {
            new.pop_front();
            self.dropped_aims += 1;
        }
        new.push_back(aim);
    }

    /// Forgets the state of the hub. The program still gets the events that it hasn't taken.
    fn disconnect(&mut self, desktop: Desktop) {
        *self = Self {
            desktop,
            dropped_aims: self.dropped_aims,
            events: std::mem::take(&mut self.events),
            ..Self::default()
        };
    }
}

fn lock(inbox: &Mutex<Inbox>) -> MutexGuard<'_, Inbox> {
    inbox.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy)]
struct Request {
    device: [u8; 6],
    change: Change,
}

#[derive(Debug, Clone, Copy)]
enum Change {
    Zero { aim: TrackingEvent, x: f32, y: f32 },
    ResetZero,
    SaveZero,
}

impl Request {
    /// What the program gets when the hub didn't do it. When it did, every program gets an event.
    fn failed(self) -> SessionEvent {
        let device = self.device;
        match self.change {
            Change::Zero { .. } | Change::ResetZero => SessionEvent::Zeroed {
                device,
                worked: false,
            },
            Change::SaveZero => SessionEvent::ZeroSaved {
                device,
                worked: false,
            },
        }
    }
}

impl Session {
    /// Starts to connect in the background. Odyssey Desktop doesn't have to run yet.
    ///
    /// # Errors
    ///
    /// Returns an error if the operating system can't start a thread.
    ///
    /// Since: Unreleased.
    pub fn new() -> std::io::Result<Self> {
        Self::start(Client::connect)
    }

    fn start(
        connect: impl AsyncFn() -> Result<Client, ClientError> + Send + 'static,
    ) -> std::io::Result<Self> {
        let inbox = Arc::<Mutex<Inbox>>::default();
        let (requests, asked) = mpsc::unbounded_channel();
        let (running, stopped) = oneshot::channel::<()>();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let shared = Arc::clone(&inbox);
        let thread = std::thread::Builder::new()
            .name("odyssey-session".into())
            .spawn(move || {
                runtime.block_on(async {
                    tokio::select! {
                        _ = stopped => {}
                        () = run(connect, &shared, asked) => {}
                    }
                });
                // On Windows, a frozen hub can hold up a blocking connect for seconds.
                runtime.shutdown_background();
            })?;
        Ok(Self {
            inbox,
            requests,
            running: Some(running),
            thread: Some(thread),
            desktop: Desktop::default(),
            devices: Arc::default(),
            screens: Arc::default(),
            aims: HashMap::new(),
            new_aims: HashMap::new(),
            dropped_aims: 0,
            events: VecDeque::new(),
        })
    }

    /// Takes what is new since the last call. Call it once per frame. It never waits for Odyssey
    /// Desktop.
    ///
    /// Since: Unreleased.
    pub fn update(&mut self) {
        let mut inbox = lock(&self.inbox);
        self.desktop = inbox.desktop;
        self.devices = Arc::clone(&inbox.devices);
        self.screens = Arc::clone(&inbox.screens);
        self.new_aims = std::mem::take(&mut inbox.new_aims);
        self.dropped_aims = inbox.dropped_aims;
        self.events.append(&mut inbox.events);
        let recent = inbox
            .aims
            .iter()
            .filter(|(_, (_, came))| came.elapsed() <= NEAREST_AIM);
        self.aims = recent.map(|(device, (aim, _))| (*device, *aim)).collect();
    }

    /// Whether the session is connected, and why not.
    ///
    /// Since: Unreleased.
    pub const fn desktop(&self) -> Desktop {
        self.desktop
    }

    /// The connected devices. Empty without a connection.
    ///
    /// Since: Unreleased.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// The calibrated screens. Empty without a connection.
    ///
    /// Since: Unreleased.
    pub fn screens(&self) -> &[ScreenInfo] {
        &self.screens
    }

    /// Where the device with this UUID aims now, or `None` if it isn't aimed at a calibrated
    /// screen.
    ///
    /// The aim can be up to half a second old, because a device can miss the markers for a moment.
    ///
    /// Since: Unreleased.
    pub fn aim(&self, device: [u8; 6]) -> Option<TrackingEvent> {
        self.aims.get(&device).copied()
    }

    /// Every aim of the device since the update before the last one, the oldest first.
    ///
    /// Most games only need [`aim`](Self::aim). Use this to draw or measure the whole movement.
    ///
    /// Since: Unreleased.
    pub fn new_aims(&self, device: [u8; 6]) -> impl ExactSizeIterator<Item = &TrackingEvent> {
        self.new_aims.get(&device).map_or_default(VecDeque::iter)
    }

    /// How many aims the session has dropped since it started, because the program didn't call
    /// [`update`](Self::update) for more than a second. It drops nothing else.
    ///
    /// Since: Unreleased.
    pub const fn dropped_aims(&self) -> u64 {
        self.dropped_aims
    }

    /// Takes the oldest event that the program hasn't taken yet. Call it until it returns `None`.
    ///
    /// Since: Unreleased.
    pub fn next_event(&mut self) -> Option<SessionEvent> {
        self.events.pop_front()
    }

    /// Zeroes the device so that the aim it has now lands on a point of its screen.
    ///
    /// `x` and `y` are fractions of the screen from its top left corner, so the center is 0.5 and
    /// 0.5. The device keeps the sight offset that the user measured. A later
    /// [`SessionEvent::Zeroed`] says whether it worked. It doesn't work without an [`aim`](Self::aim).
    ///
    /// Since: Unreleased.
    pub fn zero(&self, device: [u8; 6], x: f32, y: f32) {
        match self.aim(device) {
            // The hub uses this aim, because the device has moved when the request arrives.
            Some(aim) => self.request(device, Change::Zero { aim, x, y }),
            None => lock(&self.inbox).events.push_back(SessionEvent::Zeroed {
                device,
                worked: false,
            }),
        }
    }

    /// Goes back to the saved zero of the device, or removes its zero if none is saved.
    ///
    /// A later [`SessionEvent::Zeroed`] says whether it worked.
    ///
    /// Since: Unreleased.
    pub fn reset_zero(&self, device: [u8; 6]) {
        self.request(device, Change::ResetZero);
    }

    /// Saves the zero of the device so that it survives restarts of Odyssey Desktop.
    ///
    /// A later [`SessionEvent::ZeroSaved`] says whether it worked.
    ///
    /// Since: Unreleased.
    pub fn save_zero(&self, device: [u8; 6]) {
        self.request(device, Change::SaveZero);
    }

    fn request(&self, device: [u8; 6], change: Change) {
        // The thread only stops when the session is dropped.
        let _ = self.requests.send(Request { device, change });
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.running.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn run(
    connect: impl AsyncFn() -> Result<Client, ClientError>,
    inbox: &Mutex<Inbox>,
    mut requests: mpsc::UnboundedReceiver<Request>,
) {
    loop {
        let ended = match connect().await {
            Ok(client) => follow(&client, inbox, &mut requests).await,
            Err(error) => Err(error),
        };
        let mut desktop = Desktop::NotRunning;
        if let Err(error) = ended {
            tracing::debug!("not connected to the hub: {error}");
            if error.reason() == Some(FailureReason::HubTooOld) {
                desktop = Desktop::TooOld;
            }
        }
        lock(inbox).disconnect(desktop);
        tokio::time::sleep(RETRY).await;
    }
}

/// Fills the inbox until the connection ends.
async fn follow(
    client: &Client,
    inbox: &Mutex<Inbox>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
) -> Result<(), ClientError> {
    let mut devices = pin!(client.subscribe_device_list().await?);
    let mut screens = pin!(client.subscribe_screen_list().await?);
    let mut events = client.subscribe_events().await?;
    {
        let mut inbox = lock(inbox);
        inbox.desktop = Desktop::Connected;
        // A zero asked for while disconnected must not happen later, aimed somewhere else.
        while let Ok(late) = requests.try_recv() {
            inbox.events.push_back(late.failed());
        }
    }
    let mut sources: HashMap<[u8; 6], Source> = HashMap::new();
    let mut requests = pin!(send(client, inbox, requests));
    loop {
        tokio::select! {
            list = devices.next() => {
                let Some(list) = list.transpose()? else { return Ok(()) };
                sources.retain(|uuid, _| list.iter().any(|device| device.uuid == *uuid));
                for device in &list {
                    let source = sources.entry(device.uuid);
                    source.or_insert_with(|| Source::new(client, device));
                }
                let mut inbox = lock(inbox);
                inbox.aims.retain(|uuid, _| sources.contains_key(uuid));
                inbox.devices = list.into();
            }
            list = screens.next() => {
                let Some(list) = list.transpose()? else { return Ok(()) };
                lock(inbox).screens = list.into();
            }
            event = events.next() => {
                let Some(event) = event.transpose()? else { return Ok(()) };
                let Event::DeviceEvent(DeviceEvent(device, kind)) = event else { continue };
                if let Some(source) = sources.get_mut(&device.uuid) {
                    take(inbox, source, device.uuid, &kind);
                }
            }
            () = &mut requests => return Ok(()),
        }
    }
}

/// Sends the program's requests in their order, one at a time.
async fn send(
    client: &Client,
    inbox: &Mutex<Inbox>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
) {
    while let Some(request) = requests.recv().await {
        let listed = lock(inbox)
            .devices
            .iter()
            .find(|device| device.uuid == request.device)
            .cloned();
        let sent = match listed {
            Some(device) => {
                let device = client.device(device);
                match request.change {
                    Change::Zero { aim, x, y } => {
                        device.zero(None, Vector2 { x, y }, Some(aim)).await
                    }
                    Change::ResetZero => device.reset_zero().await,
                    Change::SaveZero => device.save_zero().await,
                }
                .map_err(|error| error.to_string())
            }
            None => Err("it is not connected".to_owned()),
        };
        if let Err(error) = sent {
            tracing::warn!(
                "could not change the zero of {:02x?}: {error}",
                request.device
            );
            lock(inbox).events.push_back(request.failed());
        }
    }
}

fn take(inbox: &Mutex<Inbox>, source: &mut Source, device: [u8; 6], kind: &DeviceEventKind) {
    let event = match *kind {
        DeviceEventKind::TrackingEvent(tracking) => {
            if has_aim(&tracking) {
                source.aimed(tracking);
                lock(inbox).add_aim(device, tracking);
            }
            return;
        }
        DeviceEventKind::ImpactEvent(impact) => SessionEvent::Shot {
            device,
            aim: source.aim_at_shot(impact.timestamp),
        },
        DeviceEventKind::ZeroResult(worked) => SessionEvent::Zeroed { device, worked },
        DeviceEventKind::SaveZeroResult(worked) => SessionEvent::ZeroSaved { device, worked },
        DeviceEventKind::BatteryEvent(battery) => SessionEvent::Battery {
            device,
            percent: battery.percent,
            charging: battery.charging,
        },
        DeviceEventKind::ImuEvent(_)
        | DeviceEventKind::StateChanged
        | DeviceEventKind::PairingResult { .. } => return,
    };
    lock(inbox).events.push_back(event);
}

/// A device that can shoot, with what it takes to find where it was aimed.
struct Source {
    history: TrackingHistory,
    /// When the latest aim of the history came.
    aimed: Instant,
    lookback_ms: Arc<AtomicU16>,
    /// Dropping it ends the shot lookback subscription.
    _lookback: JoinSet<()>,
}

impl Source {
    fn new(client: &Client, device: &Device) -> Self {
        let lookback_ms = Arc::<AtomicU16>::default();
        Self {
            history: TrackingHistory::new(HISTORY),
            aimed: Instant::now(),
            _lookback: follow_lookback(client, device, Arc::clone(&lookback_ms)),
            lookback_ms,
        }
    }

    fn aimed(&mut self, tracking: TrackingEvent) {
        // Some events carry no time and would match a lookup near zero.
        if tracking.timestamp != 0 {
            self.history.push(tracking);
            self.aimed = Instant::now();
        }
    }

    /// The aim from when the trigger broke, for an impact at a time of the device clock.
    fn aim_at_shot(&self, impact: u32) -> Option<TrackingEvent> {
        // An accessory's shot has the time of the latest aim, however old that is.
        if impact == ACCESSORY_TIMESTAMP && self.aimed.elapsed() > NEAREST_AIM {
            return None;
        }
        let latest = self.history.latest().map(|event| event.timestamp);
        let at = shot_timestamp(latest, impact, self.lookback_ms.load(Ordering::Relaxed));
        let aimed = self.history.get_closest(at);
        aimed.filter(|aimed| is_near(aimed.timestamp, at))
    }
}

fn follow_lookback(client: &Client, device: &Device, lookback_ms: Arc<AtomicU16>) -> JoinSet<()> {
    let (client, uuid) = (client.device(device.clone()), device.uuid);
    let mut task = JoinSet::new();
    task.spawn(async move {
        // The first item is the lookback as it is now.
        let mut changes = match client.subscribe_shot_lookback().await {
            Ok(changes) => pin!(changes),
            Err(error) => {
                tracing::warn!("could not follow the shot lookback of {uuid:02x?}: {error}");
                return;
            }
        };
        while let Some(Ok(lookback)) = changes.next().await {
            lookback_ms.store(lookback, Ordering::Relaxed);
        }
    });
    task
}

/// The hub reports a zero aimpoint at zero distance when it tracked the device but found no aim.
fn has_aim(tracking: &TrackingEvent) -> bool {
    tracking.distance != 0.0 || tracking.aimpoint.x != 0.0 || tracking.aimpoint.y != 0.0
}

/// Device time at which the trigger broke. The device clock wraps about every 71 minutes.
fn shot_timestamp(latest: Option<u32>, impact: u32, lookback_ms: u16) -> u32 {
    let impact = if impact == ACCESSORY_TIMESTAMP {
        latest.unwrap_or(impact)
    } else {
        impact
    };
    impact.wrapping_sub(u32::from(lookback_ms) * 1000)
}

/// Whether an aim and a shot belong together. Both are times of the device clock.
fn is_near(aimed: u32, fired: u32) -> bool {
    let apart = fired.wrapping_sub(aimed).cast_signed().unsigned_abs();
    Duration::from_micros(apart.into()) <= NEAREST_AIM
}

#[cfg(test)]
mod tests;
