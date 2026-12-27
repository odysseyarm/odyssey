//! The connection to Odyssey Desktop. A background thread owns the SDK client, reconnects for
//! as long as the game runs, and turns recoil events into aimed shots.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use bevy::prelude::{Resource, Vec2};
use futures::StreamExt as _;
use odyssey_common::MAX_SCREEN_ID;
use odyssey_hub_client::client::{Client, ClientError};
use odyssey_hub_client::tracking_history::TrackingHistory;
use odyssey_hub_common::ScreenInfo;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use odyssey_hub_server_interface::Vector2;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tonic::Code;

/// Number of screen ids.
pub(crate) const SCREENS: usize = MAX_SCREEN_ID as usize + 1;

pub(crate) type Uuid = [u8; 6];

/// An impact timestamp that means the shot came from an accessory, which has no device clock.
const ACCESSORY_TIMESTAMP: u32 = u32::MAX;
/// More than the longest shot delay, 1023 ms. A tracker makes an event for each motion message, up
/// to 1000 a second, and for each camera frame, 180 a second.
const HISTORY: usize = 2048;
/// Farther from a shot than this, an aim says nothing about it. Without an aim the hub sends
/// nothing, so the last one can be from any time.
const NEAREST_AIM: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_secs(1);
/// The SDK does not announce a new screen calibration, so ask for it.
const SCREEN_POLL: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) enum Update {
    Online,
    Offline,
    Devices(Vec<Device>),
    /// Every screen by id, `None` while it is not calibrated.
    Screens([Option<ScreenInfo>; SCREENS]),
    Tracking(Uuid, TrackingEvent),
    /// The tracking event from the moment the trigger broke.
    Shot(Uuid, TrackingEvent),
    /// A zero ended, and `true` means that it worked.
    Zeroed(Uuid, bool),
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Request {
    /// Zeroes a tracker from its report of aiming at a point of the screen, given as a fraction of
    /// the screen.
    Zero(Uuid, TrackingEvent, Vec2),
    ResetZero(Uuid),
}

#[derive(Resource)]
pub(crate) struct Link {
    updates: Mutex<Receiver<Update>>,
    requests: mpsc::UnboundedSender<Request>,
}

impl Link {
    pub(crate) fn open() -> std::io::Result<Self> {
        let (updates, receiver) = channel();
        let (requests, asked) = mpsc::unbounded_channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("hub-link".into())
            .spawn(move || runtime.block_on(run(updates, asked)))?;
        Ok(Self {
            updates: Mutex::new(receiver),
            requests,
        })
    }

    pub(crate) fn request(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    pub(crate) fn drain(&self) -> Vec<Update> {
        self.updates
            .lock()
            .map_or_else(|_| Vec::new(), |updates| updates.try_iter().collect())
    }
}

async fn run(updates: Sender<Update>, mut requests: mpsc::UnboundedReceiver<Request>) {
    loop {
        if let Err(error) = session(&updates, &mut requests).await {
            bevy::log::debug!("hub session ended: {error}");
        }
        if updates.send(Update::Offline).is_err() {
            return;
        }
        tokio::time::sleep(RETRY).await;
        // A zero asked for while disconnected must not happen later, aimed somewhere else.
        while requests.try_recv().is_ok() {}
    }
}

struct Track {
    device: Device,
    history: TrackingHistory,
    /// When the latest aim came.
    aimed: Instant,
    delay_ms: u16,
    /// Dropping it ends the shot delay subscription.
    _delay: JoinSet<()>,
}

async fn session(
    updates: &Sender<Update>,
    requests: &mut mpsc::UnboundedReceiver<Request>,
) -> Result<(), ClientError> {
    let client = Client::connect().await?;
    let mut lists = pin!(client.subscribe_device_list().await?);
    let mut events = client.subscribe_events().await?;
    let (delay_sender, mut delays) = mpsc::unbounded_channel();
    let mut tracks: HashMap<Uuid, Track> = HashMap::new();
    let mut poll = tokio::time::interval(SCREEN_POLL);
    let _ = updates.send(Update::Online);
    loop {
        let update = tokio::select! {
            list = lists.next() => {
                let Some(list) = list.transpose()? else { return Ok(()) };
                tracks.retain(|uuid, _| list.iter().any(|device| device.uuid == *uuid));
                for device in &list {
                    tracks.entry(device.uuid).or_insert_with(|| Track {
                        device: device.clone(),
                        history: TrackingHistory::new(HISTORY),
                        aimed: Instant::now(),
                        delay_ms: 0,
                        _delay: follow_delay(&client, device, &delay_sender),
                    });
                }
                Update::Devices(list)
            }
            event = events.next() => {
                let Some(event) = event.transpose()? else { return Ok(()) };
                let Event::DeviceEvent(DeviceEvent(device, kind)) = event else { continue };
                let Some(track) = tracks.get_mut(&device.uuid) else { continue };
                match kind {
                    DeviceEventKind::TrackingEvent(tracking) if has_aim(&tracking) => {
                        // Some events carry no time and would match a lookup near zero.
                        if tracking.timestamp != 0 {
                            track.history.push(tracking);
                            track.aimed = Instant::now();
                        }
                        Update::Tracking(device.uuid, tracking)
                    }
                    DeviceEventKind::ImpactEvent(impact) => {
                        let latest = track.history.latest().map(|event| event.timestamp);
                        let at = shot_timestamp(latest, impact.timestamp, track.delay_ms);
                        // An accessory's shot has the time of the latest aim, however old that is.
                        let stale = impact.timestamp == ACCESSORY_TIMESTAMP
                            && track.aimed.elapsed() > NEAREST_AIM;
                        let aimed = track.history.get_closest(at);
                        let Some(aimed) = aimed.filter(|aimed| !stale && is_near(aimed.timestamp, at))
                        else {
                            bevy::log::debug!("a shot without an aim from {:02x?}", device.uuid);
                            continue;
                        };
                        Update::Shot(device.uuid, aimed)
                    }
                    DeviceEventKind::ZeroResult(worked) => Update::Zeroed(device.uuid, worked),
                    _ => continue,
                }
            }
            Some((uuid, delay_ms)) = delays.recv() => {
                if let Some(track) = tracks.get_mut(&uuid) {
                    track.delay_ms = delay_ms;
                }
                continue;
            }
            Some(request) = requests.recv() => {
                let (Request::Zero(uuid, ..) | Request::ResetZero(uuid)) = request;
                let Some(track) = tracks.get(&uuid) else { continue };
                let device = client.device(track.device.clone());
                let sent = match request {
                    Request::Zero(_, aimed, at) => {
                        device.rezero(Vector2 { x: at.x, y: at.y }, Some(aimed)).await
                    }
                    Request::ResetZero(_) => device.reset_zero().await,
                };
                let Err(error) = sent else { continue };
                bevy::log::warn!("could not zero {uuid:02x?}: {error}");
                Update::Zeroed(uuid, false)
            }
            _ = poll.tick() => Update::Screens(screens(&client).await?),
        };
        if updates.send(update).is_err() {
            return Ok(());
        }
    }
}

async fn screens(client: &Client) -> Result<[Option<ScreenInfo>; SCREENS], ClientError> {
    let mut screens = [const { None }; SCREENS];
    for (id, screen) in (0..).zip(&mut screens) {
        *screen = match client.get_screen_info_by_id(id).await {
            Ok(info) => Some(info),
            Err(ClientError::Rpc(error)) => {
                let status = error.into_status();
                match status.code() {
                    Code::NotFound | Code::FailedPrecondition => None,
                    _ => return Err(status.into()),
                }
            }
            Err(error) => return Err(error),
        };
    }
    Ok(screens)
}

fn follow_delay(
    client: &Client,
    device: &Device,
    delays: &mpsc::UnboundedSender<(Uuid, u16)>,
) -> JoinSet<()> {
    let (client, uuid, delays) = (client.device(device.clone()), device.uuid, delays.clone());
    let mut task = JoinSet::new();
    task.spawn(async move {
        // The first item is the delay as it is now.
        let mut changes = match client.subscribe_shot_delay().await {
            Ok(changes) => pin!(changes),
            Err(error) => {
                bevy::log::warn!("could not follow the shot delay of {uuid:02x?}: {error}");
                return;
            }
        };
        while let Some(Ok(delay)) = changes.next().await {
            let _ = delays.send((uuid, delay));
        }
    });
    task
}

/// The hub reports a zero aimpoint at zero distance when it tracked the device but found no aim.
fn has_aim(tracking: &TrackingEvent) -> bool {
    tracking.distance != 0.0 || tracking.aimpoint.x != 0.0 || tracking.aimpoint.y != 0.0
}

/// Device time at which the trigger broke. The device clock wraps about every 71 minutes.
fn shot_timestamp(latest: Option<u32>, impact: u32, delay_ms: u16) -> u32 {
    let impact = if impact == ACCESSORY_TIMESTAMP {
        latest.unwrap_or(impact)
    } else {
        impact
    };
    impact.wrapping_sub(u32::from(delay_ms) * 1000)
}

/// Whether an aim and a shot belong together. Both are times of the device clock.
fn is_near(aimed: u32, fired: u32) -> bool {
    let apart = fired.wrapping_sub(aimed).cast_signed().unsigned_abs();
    Duration::from_micros(apart.into()) <= NEAREST_AIM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shot_needs_an_aim_from_about_the_same_time() {
        for (aimed, fired, near) in [
            (100_000, 100_000, true),
            (100_000, 600_000, true),
            (600_000, 100_000, true),
            (100_000, 600_001, false),
            (u32::MAX - 9_999, 10_000, true),
            (10_000, u32::MAX - 9_999, true),
        ] {
            assert_eq!(is_near(aimed, fired), near, "{aimed} {fired}");
        }
    }

    #[test]
    fn a_shot_is_scored_at_the_trigger_break() {
        for (latest, impact, delay_ms, want) in [
            (Some(90_000), 100_000, 20, 80_000),
            (Some(90_000), ACCESSORY_TIMESTAMP, 20, 70_000),
            (Some(5), 1_000, 2, u32::MAX - 999),
            (None, 100_000, 0, 100_000),
        ] {
            assert_eq!(
                shot_timestamp(latest, impact, delay_ms),
                want,
                "{latest:?} {impact}"
            );
        }
    }
}
