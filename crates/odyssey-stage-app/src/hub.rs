//! Bridge to the running hub: the device list, live tracking of physical
//! devices, and the simulator the hub may own.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use odyssey_common::MAX_SCREEN_ID;
use odyssey_hub_client::client::Client;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEventKind, Event};
use odyssey_hub_server::sim::Control;
use odyssey_sim::Snapshot;
use serde::{Serialize, Serializer};
use tokio::sync::watch;

const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const SIM_POLL: Duration = Duration::from_millis(500);
/// The hub doesn't say when a screen is calibrated.
const SCREEN_POLL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Tracking {
    pub(crate) aim_uv: [f64; 2],
    /// Meters from the top-left of the screen it aims at, +Z away from the viewer. These are
    /// stage coordinates when the stage shows that screen.
    pub(crate) position_m: [f64; 3],
    pub(crate) distance_m: f64,
    pub(crate) screen_id: u32,
    #[serde(skip)]
    pub(crate) at: Instant,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct HubDevice {
    pub(crate) uuid: String,
    pub(crate) name: String,
    pub(crate) simulated: bool,
    pub(crate) product_id: u16,
    pub(crate) firmware: [u32; 3],
    pub(crate) events_connected: bool,
    pub(crate) tracking: Option<Tracking>,
    /// The hub screen it aims at when the stage shows another one. It has no tracking then.
    pub(crate) other_screen: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct HubView {
    pub(crate) connected: bool,
    pub(crate) error: Option<String>,
    pub(crate) devices: Vec<HubDevice>,
    /// Present when the hub runs the simulator and its control socket answers.
    pub(crate) sim: Option<Snapshot>,
    /// Every calibrated screen by its id. The page gets the first one, which stands for a staged
    /// display that isn't the hub's.
    #[serde(rename = "screen", serialize_with = "first_screen")]
    pub(crate) screens: BTreeMap<u32, HubScreen>,
}

fn first_screen<S: Serializer>(
    screens: &BTreeMap<u32, HubScreen>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    screens.values().next().serialize(serializer)
}

impl HubView {
    /// Takes the tracking of devices that aim at a screen other than the one the stage shows. It
    /// is relative to their screen and would be drawn in the wrong place.
    pub(crate) fn split_off_other_screens(&mut self, staged: Option<u8>) {
        let shown = staged
            .map(u32::from)
            .or_else(|| self.screens.keys().next().copied());
        let Some(shown) = shown else { return };
        for device in &mut self.devices {
            device.other_screen = device
                .tracking
                .take_if(|tracking| tracking.screen_id != shown)
                .map(|tracking| tracking.screen_id);
        }
    }
}

#[expect(
    clippy::struct_field_names,
    reason = "the unit suffix is part of the serialized names the web front end reads"
)]
/// A screen's size in meters and the offset of its top-left in its own frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct HubScreen {
    pub(crate) width_m: f64,
    pub(crate) height_m: f64,
    pub(crate) origin_m: [f64; 2],
}

pub(crate) fn uuid_hex(uuid: [u8; 6]) -> String {
    hex::encode(uuid)
}

fn device_name(device: &Device) -> String {
    let end = device
        .name
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(device.name.len());
    String::from_utf8_lossy(&device.name[..end]).into_owned()
}

/// The hub's simulator state, over a connection kept between polls.
async fn poll_simulator(control: &mut Option<Control>) -> Option<Snapshot> {
    let mut open = match control.take() {
        Some(open) => open,
        None => Control::connect().await.ok()?,
    };
    let snapshot = open.snapshot().await.ok()?;
    *control = Some(open);
    Some(snapshot)
}

pub(crate) fn spawn(view: watch::Sender<HubView>) {
    tokio::spawn(async move {
        loop {
            let error = match run(&view).await {
                Ok(()) => "the hub closed the connection".to_owned(),
                Err(error) => error,
            };
            view.send_modify(|state| {
                state.connected = false;
                state.error = Some(error);
                state.devices.clear();
                state.sim = None;
            });
            tokio::time::sleep(RECONNECT_DELAY).await;
        }
    });
}

async fn run(view: &watch::Sender<HubView>) -> Result<(), String> {
    let client = Client::connect()
        .await
        .map_err(|error| format!("no hub running: {error}"))?;
    let mut devices = Box::pin(
        client
            .subscribe_device_list()
            .await
            .map_err(|error| error.to_string())?,
    );
    let mut events = client
        .subscribe_events_passive()
        .await
        .map_err(|error| error.to_string())?;
    view.send_modify(|state| {
        state.connected = true;
        state.error = None;
    });
    let mut poll = tokio::time::interval(SIM_POLL);
    let mut screen_poll = tokio::time::interval(SCREEN_POLL);
    let mut simulator = None;
    loop {
        tokio::select! {
            list = devices.next() => {
                let Some(list) = list else { return Ok(()) };
                let list = list.map_err(|error| error.to_string())?;
                apply_list(view, &list);
            }
            _ = screen_poll.tick() => refresh_screens(&client, view).await,
            event = events.next() => {
                let Some(event) = event else { return Ok(()) };
                if let Event::DeviceEvent(event) = event.map_err(|error| error.to_string())? {
                    apply_event(view, &event.0, &event.1);
                }
            }
            _ = poll.tick() => {
                let sim = poll_simulator(&mut simulator).await;
                view.send_if_modified(|state| {
                    let changed = state.sim.as_ref().map(|s| s.time_ms) != sim.as_ref().map(|s| s.time_ms);
                    state.sim = sim;
                    changed
                });
            }
        }
    }
}

fn apply_list(view: &watch::Sender<HubView>, list: &[Device]) {
    view.send_modify(|state| {
        let mut previous: BTreeMap<String, Option<Tracking>> = state
            .devices
            .drain(..)
            .map(|device| (device.uuid, device.tracking))
            .collect();
        state.devices = list
            .iter()
            .map(|device| {
                let uuid = uuid_hex(device.uuid);
                HubDevice {
                    tracking: previous.remove(&uuid).flatten(),
                    name: device_name(device),
                    simulated: odyssey_sim::is_simulated(&device.uuid),
                    product_id: device.product_id,
                    firmware: device.firmware_version,
                    events_connected: device.events_connected,
                    other_screen: None,
                    uuid,
                }
            })
            .collect();
    });
}

async fn refresh_screens(client: &Client, view: &watch::Sender<HubView>) {
    let mut screens = BTreeMap::new();
    for id in 0..=MAX_SCREEN_ID {
        // A screen that isn't calibrated is an error.
        let Ok(info) = client.get_screen_info_by_id(id).await else {
            continue;
        };
        let [top_left, top_right, bottom_left, _] = info.bounds;
        let width = f64::from((top_right - top_left).norm());
        let height = f64::from((bottom_left - top_left).norm());
        if width > 0.0 && height > 0.0 {
            screens.insert(
                u32::from(id),
                HubScreen {
                    width_m: width,
                    height_m: height,
                    origin_m: [f64::from(top_left.x), f64::from(top_left.y)],
                },
            );
        }
    }
    view.send_if_modified(|state| {
        let changed = state.screens != screens;
        state.screens = screens;
        changed
    });
}

fn apply_event(view: &watch::Sender<HubView>, device: &Device, kind: &DeviceEventKind) {
    let DeviceEventKind::TrackingEvent(tracking) = kind else {
        return;
    };
    view.send_if_modified(|state| {
        let uuid = uuid_hex(device.uuid);
        let origin = state
            .screens
            .get(&tracking.screen_id)
            .map_or([0.0, 0.0], |screen| screen.origin_m);
        let Some(entry) = state.devices.iter_mut().find(|entry| entry.uuid == uuid) else {
            return false;
        };
        // Client coordinates flip Y and Z relative to the scene frame.
        let translation = tracking.pose.translation;
        entry.tracking = Some(Tracking {
            aim_uv: [
                f64::from(tracking.aimpoint.x),
                f64::from(tracking.aimpoint.y),
            ],
            position_m: [
                f64::from(translation[0]) - origin[0],
                -f64::from(translation[1]) - origin[1],
                -f64::from(translation[2]),
            ],
            distance_m: f64::from(tracking.distance),
            screen_id: tracking.screen_id,
            at: Instant::now(),
        });
        false
    });
}
