//! The connection to Odyssey Desktop. A background thread owns the SDK client, reconnects for
//! as long as the game runs, and turns recoil events into aimed shots.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use bevy::prelude::Resource;
use futures::StreamExt as _;
use odyssey_hub_client::client::{Client, ClientError};
use odyssey_hub_client::tracking_history::TrackingHistory;
use odyssey_hub_common::ScreenInfo;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event, TrackingEvent};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub(crate) type Uuid = [u8; 6];

/// An impact timestamp that means the shot came from an accessory, which has no device clock.
const ACCESSORY_TIMESTAMP: u32 = u32::MAX;
/// About two seconds of tracking.
const HISTORY: usize = 256;
const RETRY: Duration = Duration::from_secs(1);
/// The SDK does not announce a new screen calibration, so ask for it.
const SCREEN_POLL: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) enum Update {
    Online,
    Offline,
    Devices(Vec<Device>),
    /// `None` while the screen is not calibrated.
    Screen(Option<ScreenInfo>),
    Tracking(Uuid, TrackingEvent),
    /// The tracking event from the moment the trigger broke.
    Shot(Uuid, TrackingEvent),
}

#[derive(Resource)]
pub(crate) struct Link(Mutex<Receiver<Update>>);

impl Link {
    pub(crate) fn open() -> std::io::Result<Self> {
        let (updates, receiver) = channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("hub-link".into())
            .spawn(move || runtime.block_on(run(updates)))?;
        Ok(Self(Mutex::new(receiver)))
    }

    pub(crate) fn drain(&self) -> Vec<Update> {
        self.0
            .lock()
            .map_or_else(|_| Vec::new(), |updates| updates.try_iter().collect())
    }
}

async fn run(updates: Sender<Update>) {
    loop {
        if let Err(error) = session(&updates).await {
            bevy::log::debug!("hub session ended: {error}");
        }
        if updates.send(Update::Offline).is_err() {
            return;
        }
        tokio::time::sleep(RETRY).await;
    }
}

struct Track {
    history: TrackingHistory,
    delay_ms: u16,
    /// Dropping it ends the shot delay subscription.
    _delay: JoinSet<()>,
}

async fn session(updates: &Sender<Update>) -> Result<(), ClientError> {
    let client = Client::connect().await?;
    let mut lists = pin!(client.subscribe_device_list().await?);
    let mut events = client.subscribe_events().await?;
    let (delay_sender, mut delays) = mpsc::unbounded_channel();
    let mut tracks: HashMap<Uuid, Track> = HashMap::new();
    let mut screen = 0;
    let mut poll = tokio::time::interval(SCREEN_POLL);
    let _ = updates.send(Update::Online);
    loop {
        let update = tokio::select! {
            list = lists.next() => {
                let Some(list) = list.transpose()? else { return Ok(()) };
                tracks.retain(|uuid, _| list.iter().any(|device| device.uuid == *uuid));
                for device in &list {
                    tracks.entry(device.uuid).or_insert_with(|| Track {
                        history: TrackingHistory::new(HISTORY),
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
                        }
                        if let Ok(id) = u8::try_from(tracking.screen_id) && id != screen {
                            screen = id;
                            poll.reset_immediately();
                        }
                        Update::Tracking(device.uuid, tracking)
                    }
                    DeviceEventKind::ImpactEvent(impact) => {
                        let latest = track.history.latest().map(|event| event.timestamp);
                        let at = shot_timestamp(latest, impact.timestamp, track.delay_ms);
                        let Some(aimed) = track.history.get_closest(at) else { continue };
                        Update::Shot(device.uuid, aimed)
                    }
                    _ => continue,
                }
            }
            Some((uuid, delay_ms)) = delays.recv() => {
                if let Some(track) = tracks.get_mut(&uuid) {
                    track.delay_ms = delay_ms;
                }
                continue;
            }
            _ = poll.tick() => Update::Screen(client.get_screen_info_by_id(screen).await.ok()),
        };
        if updates.send(update).is_err() {
            return Ok(());
        }
    }
}

fn follow_delay(
    client: &Client,
    device: &Device,
    delays: &mpsc::UnboundedSender<(Uuid, u16)>,
) -> JoinSet<()> {
    let (client, uuid, delays) = (client.device(device.clone()), device.uuid, delays.clone());
    let mut task = JoinSet::new();
    task.spawn(async move {
        if let Ok(delay) = client.get_shot_delay().await {
            let _ = delays.send((uuid, delay));
        }
        let Ok(changes) = client.subscribe_shot_delay().await else {
            return;
        };
        let mut changes = pin!(changes);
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

#[cfg(test)]
mod tests {
    use super::*;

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
