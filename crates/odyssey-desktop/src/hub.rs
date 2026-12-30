//! The UI's connection to the hub server: the device, dongle, accessory and screen lists, battery
//! states, and impact events.
//!
//! A tokio follower dials the server once it listens, subscribes to every stream, and forwards
//! changes to the [`Hub`] entity, dialling again whenever a session ends. Impact
//! events go out on a broadcast channel instead, so the UI is not woken for each one.

use std::collections::HashMap;
use std::convert::Infallible;
use std::fmt;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use backon::{ConstantBuilder, Retryable as _};
use futures::{Stream, StreamExt as _, stream};
use futures_concurrency::stream::Merge as _;
use gpui::{Context, Entity, Global};
use odyssey_hub_client::client::{Client, ClientError, DongleInfo, RpcError};
use odyssey_hub_common::accessory::{
    AccessoryMap, AccessoryProblem, AccessoryRadioInfo, MarkerUpdateStep,
};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events as oe;
use odyssey_hub_common::screens::ScreenGroupList;
use tokio::sync::{broadcast, mpsc, watch};

use crate::runtime;
use crate::views::accessories::edits::Failure;
use crate::views::{DongleTrackers, device_name_in, dongle_name};

/// How long to wait before dialling the hub server again after a session ends
/// or a connection attempt fails.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

const IMPACT_CHANNEL_CAPACITY: usize = 64;

/// The hub connection as the UI sees it. One entity per app, reachable from any
/// view through [`HubHandle`].
pub(crate) struct Hub {
    /// `None` until the first connection to the hub server succeeds.
    pub client: Option<Client>,
    pub devices: Vec<Device>,
    pub dongles: Vec<DongleInfo>,
    dongle_trackers: DongleTrackers,
    /// What every device that was connected since the app started was called.
    names: HashMap<[u8; 6], String>,
    pub accessory_radios: Vec<AccessoryRadioInfo>,
    /// Configured accessories with their names and types.
    pub accessories: AccessoryMap,
    pub accessory_radio_error: Option<String>,
    /// The calibrated screens and which go together. `None` until the hub has said.
    pub screens: Option<Arc<ScreenGroupList>>,
    /// Most recent battery state (percent, charging) per device UUID.
    pub battery_states: HashMap<[u8; 6], (u8, bool)>,
    /// The Bluetooth update of a marker board that started last. It goes on when the page that
    /// started it closes.
    pub marker_update: Option<MarkerUpdate>,
    impact_events: broadcast::Sender<(Device, oe::ImpactEvent)>,
}

/// A Bluetooth firmware update of a marker board.
#[derive(Clone)]
pub(crate) struct MarkerUpdate {
    pub board: [u8; 6],
    /// How far it is, or what to tell the user. `None` until the board takes the firmware.
    pub step: Option<Result<MarkerUpdateStep, String>>,
}

impl MarkerUpdate {
    /// The board that is being updated.
    pub(crate) fn running(&self) -> Option<[u8; 6]> {
        let sending = matches!(self.step, None | Some(Ok(MarkerUpdateStep::Sending { .. })));
        sending.then_some(self.board)
    }
}

/// Updates a marker board over Bluetooth, and sends every step of it to `steps`.
async fn follow_marker_update(
    client: &Client,
    board: [u8; 6],
    steps: &mpsc::UnboundedSender<Result<MarkerUpdateStep, Failure>>,
) -> Result<(), ClientError> {
    let version = env!("ODYSSEY_BUILD_VERSION");
    let mut update = pin!(client.update_marker_ota(board, version).await?);
    while let Some(step) = update.next().await {
        let _ = steps.send(Ok(step?));
    }
    Ok(())
}

/// The app-wide hub entity.
#[derive(Clone)]
pub(crate) struct HubHandle(pub Entity<Hub>);

impl Global for HubHandle {}

/// Server-side streams the hub follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamKind {
    DeviceList,
    DongleList,
    AccessoryRadios,
    AccessoryMap,
    Screens,
    Events,
}

impl fmt::Display for StreamKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceList => "device list",
            Self::DongleList => "dongle list",
            Self::AccessoryRadios => "accessory radios",
            Self::AccessoryMap => "accessory map",
            Self::Screens => "screen list",
            Self::Events => "event",
        })
    }
}

/// One message from the merged subscription stream, tagged with its origin.
#[derive(Debug)]
enum HubUpdate {
    Devices(Result<Vec<Device>, RpcError>),
    Dongles(Result<Vec<DongleInfo>, RpcError>),
    Accessories(Result<AccessoryMap, RpcError>),
    AccessoryRadios(Result<Vec<AccessoryRadioInfo>, RpcError>),
    Screens(Result<ScreenGroupList, RpcError>),
    Event(Result<Box<oe::Event>, RpcError>),
    /// A stream ran dry. `Merge` keeps polling the others after one ends, so
    /// the end has to be an item of its own for the session to notice it.
    Closed(StreamKind),
}

/// Why a session stopped consuming updates.
enum SessionEnd {
    StreamFailed(StreamKind, RpcError),
    StreamClosed(StreamKind),
}

/// Why the hub stopped following the server.
enum LinkDown {
    Connect(eros::ErrorUnion),
    Session(SessionEnd),
}

/// A connected hub: the device list as of connecting, plus every later update.
struct Subscriptions<Updates> {
    initial_devices: Vec<Device>,
    updates: Updates,
}

/// What the tokio side tells the model.
enum Change {
    Connected(Box<Client>),
    Disconnected,
    Devices(Vec<Device>),
    Dongles(Vec<DongleInfo>),
    Accessories(AccessoryMap),
    AccessoryRadios(Vec<AccessoryRadioInfo>),
    Screens(ScreenGroupList),
    /// The only device event that changes model state. The rest go over the
    /// broadcast channels so the UI is not woken at IMU rate.
    Battery {
        uuid: [u8; 6],
        percent: u8,
        charging: bool,
    },
}

/// Tags a stream's items with `wrap` and appends a [`HubUpdate::Closed`] marker.
fn tagged<Item>(
    source: impl Stream<Item = Result<Item, RpcError>>,
    kind: StreamKind,
    wrap: fn(Result<Item, RpcError>) -> HubUpdate,
) -> impl Stream<Item = HubUpdate> {
    source
        .map(wrap)
        .chain(stream::once(std::future::ready(HubUpdate::Closed(kind))))
}

/// Interleaves server streams into one. All items already share the
/// [`HubUpdate`] type, so the differently-typed streams need no boxing.
fn merged_updates(
    devices: impl Stream<Item = Result<Vec<Device>, RpcError>>,
    dongles: impl Stream<Item = Result<Vec<DongleInfo>, RpcError>>,
    radios: impl Stream<Item = Result<Vec<AccessoryRadioInfo>, RpcError>>,
    accessories: impl Stream<Item = Result<AccessoryMap, RpcError>>,
    screens: impl Stream<Item = Result<ScreenGroupList, RpcError>>,
    events: impl Stream<Item = Result<oe::Event, RpcError>>,
) -> impl Stream<Item = HubUpdate> {
    (
        tagged(devices, StreamKind::DeviceList, HubUpdate::Devices),
        tagged(dongles, StreamKind::DongleList, HubUpdate::Dongles),
        tagged(
            radios,
            StreamKind::AccessoryRadios,
            HubUpdate::AccessoryRadios,
        ),
        tagged(
            accessories,
            StreamKind::AccessoryMap,
            HubUpdate::Accessories,
        ),
        tagged(screens, StreamKind::Screens, HubUpdate::Screens),
        tagged(events, StreamKind::Events, |event| {
            HubUpdate::Event(event.map(Box::new))
        }),
    )
        .merge()
}

/// Connects to the hub and subscribes to every stream the hub needs. The client
/// is a plain value, so nothing is locked across the awaits.
async fn connect() -> eros::Result<(Client, Subscriptions<impl Stream<Item = HubUpdate> + use<>>)> {
    let client =
        eros::Context::context(Client::connect().await, "Failed to connect to hub server")?;
    tracing::info!("Hub connected successfully");

    let initial_devices =
        eros::Context::context(client.get_device_list().await, "Failed to get device list")?;
    let devices = eros::Context::context(
        client.subscribe_device_list().await,
        "Failed to subscribe to device list",
    )?;
    let dongles = eros::Context::context(
        client.subscribe_dongle_list().await,
        "Failed to subscribe to dongle list",
    )?;
    let radios = eros::Context::context(
        client.subscribe_accessory_radios().await,
        "Failed to subscribe to accessory radios",
    )?;
    let accessories = eros::Context::context(
        client.subscribe_accessory_map().await,
        "Failed to subscribe to accessory map",
    )?;
    let screens = eros::Context::context(
        client.subscribe_screen_group_list().await,
        "Failed to subscribe to the screen list",
    )?;
    let events = eros::Context::context(
        client.subscribe_events_passive().await,
        "Failed to subscribe to events",
    )?;

    Ok((
        client,
        Subscriptions {
            initial_devices,
            updates: merged_updates(devices, dongles, radios, accessories, screens, events),
        },
    ))
}

/// The tokio half: follows the server and forwards changes to the model.
#[derive(Clone)]
struct Follower {
    changes: mpsc::UnboundedSender<Change>,
    impact_events: broadcast::Sender<(Device, oe::ImpactEvent)>,
}

impl Follower {
    /// Follows the hub server for as long as the future lives, reconnecting
    /// whenever a session ends.
    async fn run(self, mut server_ready: watch::Receiver<bool>) {
        // The server has to be listening before the first dial.
        if server_ready.wait_for(|ready| *ready).await.is_err() {
            return;
        }
        let backoff = ConstantBuilder::new()
            .with_delay(RECONNECT_DELAY)
            .without_max_times();
        // A session never ends well, so with no retry limit this only
        // completes by being dropped.
        let _ = (|| {
            let follower = self.clone();
            async move { follower.follow_server().await }
        })
        .retry(backoff)
        .notify(|down, delay| match down {
            LinkDown::Connect(error) => tracing::error!("{error:?}"),
            LinkDown::Session(SessionEnd::StreamFailed(stream, error)) => {
                tracing::error!("{stream} stream error: {error}");
                tracing::warn!("Reconnecting in {delay:?}...");
            }
            LinkDown::Session(SessionEnd::StreamClosed(stream)) => {
                tracing::warn!("{stream} stream ended");
                tracing::warn!("Reconnecting in {delay:?}...");
            }
        })
        .await;
    }

    /// Dials the server and applies its updates until the session ends.
    async fn follow_server(&self) -> Result<Infallible, LinkDown> {
        tracing::info!("Hub connecting to server...");
        let (client, subscriptions) = connect().await.map_err(LinkDown::Connect)?;
        // Publish only once connected, so readers never see a half-dialled
        // client.
        let _ = self.changes.send(Change::Connected(Box::new(client)));
        let end = self.run_session(subscriptions).await;
        let _ = self.changes.send(Change::Disconnected);
        Err(LinkDown::Session(end))
    }

    /// Applies updates until any stream fails or ends. The stale half of a
    /// broken subscription must not keep serving the UI.
    async fn run_session(
        &self,
        subscriptions: Subscriptions<impl Stream<Item = HubUpdate>>,
    ) -> SessionEnd {
        let _ = self
            .changes
            .send(Change::Devices(subscriptions.initial_devices));

        let mut updates = pin!(subscriptions.updates);
        while let Some(update) = updates.next().await {
            match update {
                HubUpdate::Devices(Ok(list)) => {
                    tracing::debug!("Device list update: {} devices", list.len());
                    let _ = self.changes.send(Change::Devices(list));
                }
                HubUpdate::Dongles(Ok(list)) => {
                    tracing::debug!("Dongle list update: {} dongles", list.len());
                    let _ = self.changes.send(Change::Dongles(list));
                }
                HubUpdate::AccessoryRadios(Ok(list)) => {
                    let _ = self.changes.send(Change::AccessoryRadios(list));
                }
                HubUpdate::Accessories(Ok(map)) => {
                    let _ = self.changes.send(Change::Accessories(map));
                }
                HubUpdate::Screens(Ok(list)) => {
                    let _ = self.changes.send(Change::Screens(list));
                }
                HubUpdate::Event(Ok(event)) => self.handle_event(&event),
                HubUpdate::Devices(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::DeviceList, error);
                }
                HubUpdate::Dongles(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::DongleList, error);
                }
                HubUpdate::AccessoryRadios(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::AccessoryRadios, error);
                }
                HubUpdate::Accessories(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::AccessoryMap, error);
                }
                HubUpdate::Screens(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::Screens, error);
                }
                HubUpdate::Event(Err(error)) => {
                    return SessionEnd::StreamFailed(StreamKind::Events, error);
                }
                HubUpdate::Closed(stream) => return SessionEnd::StreamClosed(stream),
            }
        }
        // Every stream ends with a `Closed` marker, which returns above.
        unreachable!("merged stream ended without a Closed marker")
    }

    fn handle_event(&self, event: &oe::Event) {
        tracing::trace!("Hub event: {:?}", event);
        if let oe::Event::DeviceEvent(oe::DeviceEvent(device, kind)) = event {
            match kind {
                oe::DeviceEventKind::TrackingEvent(_) => return,
                oe::DeviceEventKind::ImpactEvent(impact) => {
                    let _ = self.impact_events.send((device.clone(), *impact));
                }
                _ => {}
            }
        }
        if let oe::Event::DeviceEvent(oe::DeviceEvent(
            device,
            oe::DeviceEventKind::BatteryEvent(battery),
        )) = &event
        {
            let _ = self.changes.send(Change::Battery {
                uuid: device.uuid,
                percent: battery.percent,
                charging: battery.charging,
            });
        }
    }
}

impl Hub {
    /// Creates the model and starts following the server once `server_ready`
    /// turns true. The follower task ends when the model is dropped.
    pub(crate) fn new(server_ready: watch::Receiver<bool>, cx: &mut Context<Self>) -> Self {
        let (impact_events, _) = broadcast::channel(IMPACT_CHANNEL_CAPACITY);
        let (changes, mut receiver) = mpsc::unbounded_channel();

        let follower = Follower {
            changes,
            impact_events: impact_events.clone(),
        };
        let task = runtime::spawn(follower.run(server_ready));

        cx.spawn(async move |this, cx| {
            // Aborts the follower when the model drops this task.
            let _stop = AbortOnDrop(task);
            while let Some(change) = receiver.recv().await {
                let applied = this.update(cx, |hub, cx| hub.apply(change, cx));
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            client: None,
            devices: Vec::new(),
            dongles: Vec::new(),
            dongle_trackers: DongleTrackers::default(),
            names: HashMap::new(),
            accessory_radios: Vec::new(),
            accessories: AccessoryMap::new(),
            accessory_radio_error: None,
            screens: None,
            battery_states: HashMap::new(),
            marker_update: None,
            impact_events,
        }
    }

    /// Updates a marker board over Bluetooth, unless another update runs.
    pub(crate) fn update_marker(&mut self, board: [u8; 6], cx: &mut Context<Self>) {
        if self
            .marker_update
            .as_ref()
            .is_some_and(|update| update.running().is_some())
        {
            return;
        }
        let client = self.client();
        self.show_marker_update(board, None, cx);
        let (steps, mut shown) = mpsc::unbounded_channel();
        runtime::spawn(async move {
            let ended = match client {
                Some(client) => follow_marker_update(&client, board, &steps)
                    .await
                    .map_err(Failure::from),
                None => Err(Failure::Known(AccessoryProblem::NotReady)),
            };
            if let Err(failure) = ended {
                let _ = steps.send(Err(failure));
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(step) = shown.recv().await {
                let _ = this.update(cx, |hub, cx| {
                    hub.show_marker_update(board, Some(step), cx);
                });
            }
        })
        .detach();
    }

    fn show_marker_update(
        &mut self,
        board: [u8; 6],
        step: Option<Result<MarkerUpdateStep, Failure>>,
        cx: &mut Context<Self>,
    ) {
        let step = step.map(|step| {
            step.map_err(|failure| {
                failure.text(
                    "Couldn't update the marker board.",
                    " Make sure it's turned on and within range, then try again. If it doesn't connect, plug it in by USB and select Install update in Devices.",
                )
            })
        });
        self.marker_update = Some(MarkerUpdate { board, step });
        cx.notify();
    }

    fn apply(&mut self, change: Change, cx: &mut Context<Self>) {
        match change {
            Change::Connected(client) => self.client = Some(*client),
            Change::Disconnected => {
                self.client = None;
                self.accessory_radios.clear();
                self.accessory_radio_error =
                    Some("Odyssey isn't ready yet. Wait a moment and try again.".into());
            }
            Change::Devices(list) => {
                for device in &list {
                    self.names
                        .insert(device.uuid, device_name_in(device, &list));
                }
                self.devices = list;
            }
            Change::Dongles(list) => {
                self.dongle_trackers.note(&list);
                self.dongles = list;
            }
            Change::AccessoryRadios(list) => {
                self.accessory_radios = list;
                self.accessory_radio_error = None;
            }
            Change::Accessories(map) => self.accessories = map,
            Change::Screens(list) => self.screens = Some(Arc::new(list)),
            Change::Battery {
                uuid,
                percent,
                charging,
            } => {
                tracing::debug!(
                    "BatteryEvent received for {uuid:02x?}: {percent}% charging={charging}"
                );
                self.battery_states.insert(uuid, (percent, charging));
            }
        }
        cx.notify();
    }

    /// What a tracker is called, also while it isn't connected.
    pub(crate) fn name_of(&self, uuid: [u8; 6]) -> String {
        let known = self.names.get(&uuid).cloned();
        known.unwrap_or_else(|| "Your tracker".into())
    }

    /// What a dongle is called among the ones that are plugged in.
    pub(crate) fn dongle_name(&self, id: &str) -> String {
        self.dongle_name_among(id, self.dongles.iter().map(|dongle| dongle.id.as_str()))
    }

    /// What a dongle is called in a list that shows the `listed` ids.
    pub(crate) fn dongle_name_among<'a>(
        &self,
        id: &str,
        listed: impl IntoIterator<Item = &'a str>,
    ) -> String {
        dongle_name(id, listed, &self.dongle_trackers, &self.devices)
    }

    /// The connected client, or `None` before the hub server first answers.
    pub(crate) fn client(&self) -> Option<Client> {
        self.client.clone()
    }

    pub(crate) fn subscribe_impact(&self) -> broadcast::Receiver<(Device, oe::ImpactEvent)> {
        self.impact_events.subscribe()
    }
}

/// Aborts a tokio task when dropped.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list stream that ends must surface as a `Closed` item even while the
    /// other streams stay open. That is what turns a silent stale list into a
    /// reconnect.
    #[tokio::test]
    async fn ended_stream_is_reported_while_others_stay_open() {
        let devices = stream::iter([Ok::<Vec<Device>, RpcError>(Vec::new())]);
        let dongles = stream::pending::<Result<Vec<DongleInfo>, RpcError>>();
        let radios = stream::pending::<Result<Vec<AccessoryRadioInfo>, RpcError>>();
        let accessories = stream::pending::<Result<AccessoryMap, RpcError>>();
        let screens = stream::pending::<Result<ScreenGroupList, RpcError>>();
        let events = stream::pending::<Result<oe::Event, RpcError>>();

        let updates: Vec<HubUpdate> =
            merged_updates(devices, dongles, radios, accessories, screens, events)
                .take(2)
                .collect()
                .await;

        assert!(matches!(
            updates.as_slice(),
            [
                HubUpdate::Devices(Ok(list)),
                HubUpdate::Closed(StreamKind::DeviceList)
            ] if list.is_empty()
        ));
    }
}
