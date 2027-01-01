//! [`HubService`]: the hub's state, its lists and the calls that aren't about one tracker.

use futures::stream::BoxStream;
use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::{
    AccessoryAssignment, AccessoryInfoMap, AccessoryMap, AccessoryRadioInfo, MarkerUpdateStep,
    NewAccessory,
};
use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::DongleInfo;
use odyssey_hub_common::events::Event;
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::{BroadcastStream, WatchStream};

use super::accessory_info::{assign, forget, pair};
use super::apps::AppUse;
use super::device::HubDevice;
use super::error::{HubError, Task};
use super::shot_lookbacks::ShotLookbacks;
use super::task_sender::TaskSender;
use crate::accessories::{AccessoryRadios, MarkerDemand, MarkerDemandGuard};
use crate::accessory_store::AccessoryStore;
use crate::device_list::DeviceList;
use crate::device_tasks::DongleTaskMessage;
use crate::dongle_list::DongleList;
use crate::screen_group_store::ScreenGroupStore;
use crate::screen_watch::ScreenCalibrations;

/// Everything the hub can do. Clones are the same hub.
///
/// It lives as long as [`run_server`](crate::run_server) does. After that, the lists stay as they
/// were and calls to a device fail.
#[derive(Clone)]
pub struct HubService {
    /// Live devices, kept current by the message forwarder.
    pub(crate) device_list: DeviceList,

    /// Low-level device events for every subscriber.
    pub(crate) event_sender: broadcast::Sender<Event>,
    pub(crate) marker_demand: MarkerDemand,
    pub(crate) app_use: AppUse,

    /// Fires on every device list change (connect, disconnect, update).
    pub(crate) device_list_change_sender: watch::Sender<()>,

    pub(crate) screen_calibrations: ScreenCalibrations,
    pub(crate) screen_groups: ScreenGroupStore,

    pub(crate) shot_lookbacks: ShotLookbacks,

    pub(crate) accessories: AccessoryStore,
    /// What the accessory manager works with, and whether each is connected. Only the manager writes
    /// it.
    pub(crate) accessory_connections: watch::Sender<AccessoryMap>,
    pub(crate) accessory_radios: AccessoryRadios,

    /// Live dongles, kept apart from `device_list`.
    pub(crate) dongle_list: DongleList,

    /// Fires on every dongle list change.
    pub(crate) dongle_list_change_sender: watch::Sender<()>,

    /// Messages to the program that runs the hub.
    pub(crate) app_message_sender: mpsc::UnboundedSender<crate::Message>,
}

impl std::fmt::Debug for HubService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HubService").finish_non_exhaustive()
    }
}

/// Keeps a screen's markers lit until it is dropped.
#[derive(Debug)]
pub struct MarkerHold {
    screen: ScreenId,
    _demand: MarkerDemandGuard,
}

impl Drop for MarkerHold {
    fn drop(&mut self) {
        tracing::info!(screen_id = self.screen.get(), "Marker demand released");
    }
}

/// The value of `state` now, and again after every change. A subscriber that falls behind gets the
/// newest one next.
pub(crate) fn updates<T: Clone + Send + Sync + 'static, U: 'static>(
    state: watch::Receiver<T>,
    show: impl Fn(T) -> U + Send + 'static,
) -> BoxStream<'static, U> {
    Box::pin(WatchStream::new(state).map(show))
}

/// Lists: each has the state now and after every change.
impl HubService {
    pub fn device_list(&self) -> Vec<Device> {
        self.device_list.snapshot()
    }

    pub fn subscribe_device_list(&self) -> BoxStream<'static, Vec<Device>> {
        let devices = self.device_list.clone();
        updates(self.device_list_change_sender.subscribe(), move |()| {
            devices.snapshot()
        })
    }

    pub fn subscribe_dongle_list(&self) -> BoxStream<'static, Vec<DongleInfo>> {
        let dongles = self.dongle_list.clone();
        updates(self.dongle_list_change_sender.subscribe(), move |()| {
            dongles.snapshot()
        })
    }

    pub fn accessory_radios(&self) -> Vec<AccessoryRadioInfo> {
        self.accessory_radios.snapshots.borrow().clone()
    }

    pub fn subscribe_accessory_radios(&self) -> BoxStream<'static, Vec<AccessoryRadioInfo>> {
        updates(self.accessory_radios.snapshots.subscribe(), |radios| radios)
    }

    /// The paired accessories, and whether each is connected.
    pub fn accessory_map(&self) -> AccessoryMap {
        accessory_map(
            &self.accessories.current(),
            &self.accessory_connections.borrow(),
        )
    }

    pub fn subscribe_accessory_map(&self) -> BoxStream<'static, AccessoryMap> {
        let saved = self.accessories.subscribe();
        let connections = self.accessory_connections.subscribe();
        let changed = WatchStream::new(saved.clone())
            .map(drop)
            .merge(WatchStream::from_changes(connections.clone()).map(drop));
        let mut sent = None;
        Box::pin(changed.filter_map(move |()| {
            let map = accessory_map(&saved.borrow(), &connections.borrow());
            if sent.as_ref() == Some(&map) {
                return None;
            }
            sent = Some(map.clone());
            Some(map)
        }))
    }
}

/// Events and the markers that the trackers need to be seen.
impl HubService {
    /// What the devices do, with the markers of every screen lit while the stream lives.
    pub fn subscribe_events(&self) -> BoxStream<'static, Event> {
        self.events(Some(self.marker_demand.acquire(None)))
    }

    /// Like [`Self::subscribe_events`], but it leaves the markers alone.
    pub fn subscribe_events_passive(&self) -> BoxStream<'static, Event> {
        self.events(None)
    }

    /// Like [`Self::subscribe_events`], with only the markers of one screen lit. The events are
    /// about every screen.
    ///
    /// # Errors
    ///
    /// The hub doesn't track a screen with this number.
    pub fn subscribe_events_for_screen(
        &self,
        screen: ScreenId,
    ) -> Result<BoxStream<'static, Event>, HubError> {
        let demand = self.marker_demand.acquire(Some(tracked(screen)?));
        Ok(self.events(Some(demand)))
    }

    fn events(&self, demand: Option<MarkerDemandGuard>) -> BoxStream<'static, Event> {
        let events = BroadcastStream::new(self.event_sender.subscribe());
        Box::pin(events.filter_map(move |event| {
            // Lives as long as the stream.
            let _ = &demand;
            match event {
                Ok(event) => Some(event),
                // Tracking events can outrun a busy subscriber. Skipping the dropped ones is
                // correct. Ending the stream would also lose every later impact and pairing result.
                Err(BroadcastStreamRecvError::Lagged(missed)) => {
                    tracing::debug!("event subscriber lagged {missed} events");
                    None
                }
            }
        }))
    }

    /// Keeps the markers of a screen lit until the result is dropped.
    ///
    /// # Errors
    ///
    /// The hub doesn't track a screen with this number.
    pub fn hold_markers(&self, screen: ScreenId) -> Result<MarkerHold, HubError> {
        let demand = self.marker_demand.acquire(Some(tracked(screen)?));
        tracing::info!(screen_id = screen.get(), "Marker demand acquired");
        Ok(MarkerHold {
            screen,
            _demand: demand,
        })
    }

    /// Whether another program follows the trackers right now, such as a game.
    pub fn is_used_by_apps(&self) -> bool {
        self.app_use.is_used()
    }
}

/// Accessories.
impl HubService {
    /// Pairs an accessory and adds it to the list.
    ///
    /// # Errors
    ///
    /// The accessory or its radio didn't take part, or the list can't be saved.
    pub async fn enroll_accessory(
        &self,
        address: [u8; 6],
        mut new: NewAccessory,
    ) -> Result<(), HubError> {
        let radio = self.accessory_radios.enroll(address, new.clone().into());
        new.radio = radio.await?;
        let edit = |accessories: &mut _| pair(accessories, address, new);
        Ok(self.accessories.edit(edit).await?)
    }

    /// Forgets an accessory.
    ///
    /// # Errors
    ///
    /// It isn't in the list, or the list can't be saved.
    pub async fn forget_accessory(&self, address: [u8; 6]) -> Result<(), HubError> {
        let edit = |accessories: &mut _| forget(accessories, address);
        Ok(self.accessories.edit(edit).await?)
    }

    /// Has an accessory belong to a device, a screen or nothing.
    ///
    /// # Errors
    ///
    /// It isn't in the list, can't belong to that, or the list can't be saved.
    pub async fn assign_accessory(
        &self,
        address: [u8; 6],
        assignment: Option<AccessoryAssignment>,
    ) -> Result<(), HubError> {
        let edit = |accessories: &mut _| assign(accessories, address, assignment);
        Ok(self.accessories.edit(edit).await?)
    }

    /// Briefly connects to a marker board and has it decide by itself when to light its markers.
    ///
    /// # Errors
    ///
    /// It isn't in the list, isn't a marker board, or can't be reached.
    pub async fn reset_marker_mode(&self, address: [u8; 6]) -> Result<(), HubError> {
        let configured = self.accessories.current();
        let reset = self
            .accessory_radios
            .reset_marker_mode(address, &configured);
        Ok(reset.await?)
    }

    /// Updates a marker board over Bluetooth to the firmware that comes with `desktop_version`. The
    /// steps end with one that says how it ended. The update goes on when nobody reads them.
    ///
    /// # Errors
    ///
    /// It isn't in the list, isn't a marker board, or its radio is busy.
    pub async fn update_marker_board(
        &self,
        address: [u8; 6],
        desktop_version: semver::Version,
    ) -> Result<BoxStream<'static, Result<MarkerUpdateStep, HubError>>, HubError> {
        let configured = self.accessories.current();
        let steps = self
            .accessory_radios
            .update_marker_ota(address, &configured, desktop_version)
            .await?;
        Ok(Box::pin(steps.map(|step| step.map_err(HubError::from))))
    }
}

/// Single devices and dongles.
impl HubService {
    /// The device with this serial number, connected or not. Its calls fail while it isn't.
    pub fn device(&self, uuid: [u8; 6]) -> HubDevice {
        HubDevice::new(self.clone(), uuid)
    }

    /// The command channel of a listed dongle's task.
    pub(super) fn dongle_task(&self, id: &str) -> Result<TaskSender<DongleTaskMessage>, HubError> {
        let sender = self
            .dongle_list
            .task_sender(id)
            .ok_or(HubError::NotFound(Task::Dongle))?;
        Ok(TaskSender::new(Task::Dongle, sender))
    }

    /// Has a dongle forget every tracker and accessory it is paired with.
    ///
    /// # Errors
    ///
    /// The dongle isn't plugged in or didn't answer.
    pub async fn clear_dongle_bonds(&self, dongle: &str) -> Result<(), HubError> {
        self.dongle_task(dongle)?
            .request(|reply| DongleTaskMessage::ClearBonds { reply })
            .await
    }
}

/// `screen`, if the hub tracks one with this number.
fn tracked(screen: ScreenId) -> Result<ScreenId, HubError> {
    if screen.is_tracked() {
        return Ok(screen);
    }
    Err(HubError::OutOfRange("screen id"))
}

/// The accessories in `saved` with whether each is connected. A connection of the manager doesn't
/// count when it is of another type or over another radio, because the manager is about to end it.
fn accessory_map(saved: &AccessoryInfoMap, connections: &AccessoryMap) -> AccessoryMap {
    let entries = saved.iter().map(|(id, info)| {
        let connected = connections.get(id).is_some_and(|(used, connected)| {
            *connected && used.ty == info.ty && used.radio == info.radio
        });
        (*id, (info.clone(), connected))
    });
    entries.collect()
}

#[cfg(test)]
pub(crate) mod tests;
