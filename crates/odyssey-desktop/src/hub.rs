//! What the hub reports, for the UI: the device, dongle, accessory and screen lists, battery
//! states, and impact events.
//!
//! The hub runs in this process, so the UI calls the functions of its [`HubService`]. A Tokio task
//! follows the lists and forwards every change to the [`Hub`] entity. Impact events go out on a
//! broadcast channel instead, so the UI is not woken for each one.

use std::collections::HashMap;
use std::pin::pin;
use std::sync::Arc;

use futures::{Stream, StreamExt as _};
use futures_concurrency::stream::Merge as _;
use gpui::{Context, Entity, Global};
use odyssey_hub_common::accessory::{
    AccessoryMap, AccessoryProblem, AccessoryRadioInfo, MarkerUpdateStep,
};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::DongleInfo;
use odyssey_hub_common::events as oe;
use odyssey_hub_common::screens::ScreenGroupList;
use odyssey_hub_server::{HubError, HubService};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::task::AbortOnDropHandle;

use crate::components::firmware_update::desktop_version;
use crate::runtime;
use crate::views::accessories::edits::Failure;
use crate::views::{DongleTrackers, device_name_in, dongle_name};

const IMPACT_CHANNEL_CAPACITY: usize = 64;

/// The hub as the UI sees it. One entity per app, reachable from any view through [`HubHandle`].
pub(crate) struct Hub {
    /// `None` until the hub runs, and after it stopped.
    pub service: Option<HubService>,
    server: watch::Receiver<Option<HubService>>,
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
    impact_events: Impacts,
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
    service: &HubService,
    board: [u8; 6],
    steps: &mpsc::UnboundedSender<Result<MarkerUpdateStep, Failure>>,
) -> Result<(), HubError> {
    let mut update = service
        .update_marker_board(board, desktop_version())
        .await?;
    while let Some(step) = update.next().await {
        let _ = steps.send(Ok(step?));
    }
    Ok(())
}

/// The app-wide hub entity.
#[derive(Clone)]
pub(crate) struct HubHandle(pub Entity<Hub>);

impl Global for HubHandle {}

/// What the hub reports to the UI.
enum Change {
    Started(HubService),
    Stopped,
    Devices(Vec<Device>),
    Dongles(Vec<DongleInfo>),
    Accessories(AccessoryMap),
    AccessoryRadios(Vec<AccessoryRadioInfo>),
    Screens(ScreenGroupList),
    /// The only device event that changes what the UI shows. The UI isn't woken for the others.
    Battery {
        uuid: [u8; 6],
        percent: u8,
        charging: bool,
    },
}

type Impacts = broadcast::Sender<(Device, oe::ImpactEvent)>;

/// Every list of the hub now and after each change, and the events of the devices.
fn updates(service: &HubService, impacts: Impacts) -> impl Stream<Item = Change> + use<> {
    let events = service.subscribe_events_passive();
    (
        service.subscribe_device_list().map(Change::Devices),
        service.subscribe_dongle_list().map(Change::Dongles),
        service
            .subscribe_accessory_radios()
            .map(Change::AccessoryRadios),
        service.subscribe_accessory_map().map(Change::Accessories),
        service.subscribe_screen_group_list().map(Change::Screens),
        events.filter_map(move |event| std::future::ready(on_event(event, &impacts))),
    )
        .merge()
}

fn on_event(event: oe::Event, impacts: &Impacts) -> Option<Change> {
    let oe::Event::DeviceEvent(oe::DeviceEvent(device, kind)) = event else {
        return None;
    };
    match kind {
        oe::DeviceEventKind::ImpactEvent(impact) => {
            let _ = impacts.send((device, impact));
            None
        }
        oe::DeviceEventKind::BatteryEvent(battery) => Some(Change::Battery {
            uuid: device.uuid,
            percent: battery.percent,
            charging: battery.charging,
        }),
        _ => None,
    }
}

/// Forwards what the hub reports, from when it runs until it stops.
async fn follow(
    mut server: watch::Receiver<Option<HubService>>,
    impacts: Impacts,
    changes: mpsc::UnboundedSender<Change>,
) {
    let Some(service) = started(&mut server).await else {
        return;
    };
    // The lists stay as they were when the hub stops, so they don't tell.
    let stopped = async move {
        let _ = server.wait_for(Option::is_none).await;
    };
    let mut updates = pin!(updates(&service, impacts).take_until(stopped));
    let _ = changes.send(Change::Started(service));
    while let Some(change) = updates.next().await {
        let _ = changes.send(change);
    }
    let _ = changes.send(Change::Stopped);
}

/// The hub, once it runs. `None` if it couldn't start.
async fn started(server: &mut watch::Receiver<Option<HubService>>) -> Option<HubService> {
    let service = server.wait_for(Option::is_some).await.ok()?;
    service.clone()
}

impl Hub {
    /// Creates the model, which follows the hub as soon as `server` has it.
    pub(crate) fn new(server: watch::Receiver<Option<HubService>>, cx: &mut Context<Self>) -> Self {
        let (impact_events, _) = broadcast::channel(IMPACT_CHANNEL_CAPACITY);
        let (changes, mut receiver) = mpsc::unbounded_channel();
        let task = runtime::spawn(follow(server.clone(), impact_events.clone(), changes));

        cx.spawn(async move |this, cx| {
            // Aborts the follower when the model drops this task.
            let _stop = AbortOnDropHandle::new(task);
            while let Some(change) = receiver.recv().await {
                let applied = this.update(cx, |hub, cx| hub.apply(change, cx));
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            service: None,
            server,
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
        let service = self.service();
        self.show_marker_update(board, None, cx);
        let (steps, mut shown) = mpsc::unbounded_channel();
        runtime::spawn(async move {
            let ended = match service {
                Some(service) => follow_marker_update(&service, board, &steps)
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
            Change::Started(service) => self.service = Some(service),
            Change::Stopped => {
                self.service = None;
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

    /// The hub's functions, or `None` while it doesn't run.
    pub(crate) fn service(&self) -> Option<HubService> {
        self.service.clone()
    }

    /// The hub's functions, once it runs. `None` if it couldn't start.
    pub(crate) fn started(&self) -> impl Future<Output = Option<HubService>> + Send + use<> {
        let mut server = self.server.clone();
        async move { started(&mut server).await }
    }

    pub(crate) fn subscribe_impact(&self) -> broadcast::Receiver<(Device, oe::ImpactEvent)> {
        self.impact_events.subscribe()
    }
}
