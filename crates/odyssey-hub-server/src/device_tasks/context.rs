//! State every device task shares: the outboxes to the server, and the user's calibrations and
//! offsets.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use nalgebra::{Isometry3, Translation3};
use odyssey_hub_common::config::SavedZero;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use odyssey_protocol::DeviceName;
use odyssey_protocol::v1::{Prop, PropId};
use odyssey_usb::device::VmDevice;
use tokio::sync::{Mutex, broadcast, mpsc};

use super::messages::Message;
use super::tracking::{ReplacedZero, ZeroAnchor, ZeroBasis};
use crate::screen_group_store::ScreenGroupStore;
pub(super) use crate::screen_watch::{Calibrations, ScreenCalibrations};

/// BLE address (or, for wired units, the device UUID that stands in for it).
pub(super) type DeviceAddress = [u8; 6];

/// The zero in use of each tracker, saved or not.
pub(super) type DeviceOffsets = Arc<Mutex<HashMap<DeviceAddress, Isometry3<f32>>>>;

/// The sight offset of each tracker whose zero was removed, for its next zero. A zero has its own.
pub(super) type SightOffsets = Arc<Mutex<HashMap<DeviceAddress, Translation3<f32>>>>;

/// How the zero of each tracker without a handler was taken, for when it connects.
pub(super) type ZeroBases = Arc<Mutex<HashMap<DeviceAddress, ZeroBasis>>>;

/// What the last reset or removal of each tracker's zero replaced, until that zero changes again.
/// It is kept here so that it can still be undone after the tracker disconnects and comes back.
pub(super) type ReplacedZeros = Arc<Mutex<HashMap<DeviceAddress, ReplacedZero>>>;

/// Device name by BLE address, shared between hub managers and direct USB handlers.
/// Updated on USB rename so BLE reconnects use the current name.
pub(super) type BondNames = Arc<Mutex<HashMap<DeviceAddress, String>>>;

/// What the user saved for the screens and trackers, as the hub loaded it. The default has nothing
/// saved and leaves the user's files alone, as tests and the tracking regression must.
#[derive(Default)]
pub(crate) struct SavedSettings {
    pub(crate) screen_calibrations: ScreenCalibrations,
    pub(crate) screen_groups: ScreenGroupStore,
    pub(crate) zeros: HashMap<DeviceAddress, SavedZero<ZeroAnchor>>,
    pub(crate) sight_offsets: SightOffsets,
    /// Where marker corrections are saved. `None` leaves stored calibrations alone.
    pub(crate) screens_dir: Option<Arc<Path>>,
}

/// State and outboxes every device-facing task needs. Cloning is cheap (all shared).
#[derive(Clone)]
pub(super) struct DeviceTaskContext {
    pub(super) message_channel: mpsc::Sender<Message>,
    pub(super) screen_calibrations: ScreenCalibrations,
    pub(super) screen_groups: ScreenGroupStore,
    pub(super) device_offsets: DeviceOffsets,
    pub(super) sight_offsets: SightOffsets,
    pub(super) zero_bases: ZeroBases,
    pub(super) replaced_zeros: ReplacedZeros,
    pub(super) event_sender: broadcast::Sender<Event>,
    pub(super) bond_names: BondNames,
    pub(super) screens_dir: Option<Arc<Path>>,
}

impl DeviceTaskContext {
    pub(super) fn new(
        message_channel: mpsc::Sender<Message>,
        event_sender: broadcast::Sender<Event>,
        saved: SavedSettings,
    ) -> Self {
        let SavedSettings {
            screen_calibrations,
            screen_groups,
            zeros,
            sight_offsets,
            screens_dir,
        } = saved;
        let (offsets, bases) = zeros
            .into_iter()
            .map(|(uuid, zero)| ((uuid, zero.offset), (uuid, ZeroBasis::from(zero.taken))))
            .unzip();
        Self {
            message_channel,
            screen_calibrations,
            screen_groups,
            device_offsets: Arc::new(Mutex::new(offsets)),
            sight_offsets,
            zero_bases: Arc::new(Mutex::new(bases)),
            replaced_zeros: Arc::default(),
            event_sender,
            bond_names: Arc::default(),
            screens_dir,
        }
    }

    /// Broadcasts a device event. Having no subscribers is normal, so a failed send is ignored.
    pub(super) fn emit_device_event(&self, device: &Device, kind: DeviceEventKind) {
        let _ = self
            .event_sender
            .send(Event::DeviceEvent(DeviceEvent(device.clone(), kind)));
    }

    /// Asks a unit behind Bluetooth for its name, and remembers it for the unit's address.
    pub(super) async fn reported_name(
        &self,
        link: &VmDevice,
        address: DeviceAddress,
    ) -> Option<DeviceName> {
        let Ok(Prop::Name(name)) = link.read_prop(PropId::Name).await else {
            return None;
        };
        if name.is_empty() {
            return None;
        }
        self.bond_names
            .lock()
            .await
            .insert(address, name.to_string());
        Some(name)
    }

    /// The last known name of a unit behind Bluetooth, empty without one.
    pub(super) async fn remembered_name(&self, address: DeviceAddress) -> [u8; 33] {
        let names = self.bond_names.lock().await;
        Device::name_bytes(names.get(&address).map_or("", String::as_str))
    }

    /// Ends the undo of the last reset or removal of a tracker's zero, and returns what it would
    /// have put back.
    pub(super) async fn take_replaced_zero(&self, uuid: DeviceAddress) -> Option<ReplacedZero> {
        self.replaced_zeros.lock().await.remove(&uuid)
    }

    /// Room for one message to the server, for a message that has to be queued under a lock, where
    /// nothing can wait. `None` during shutdown.
    pub(super) async fn reserve_message(&self) -> Option<mpsc::Permit<'_, Message>> {
        self.message_channel.reserve().await.ok()
    }

    /// Tells the server's device list about a change. The list outlives every task, so a
    /// failed send only happens during shutdown and is ignored.
    pub(super) async fn send_message(&self, message: Message) {
        let _ = self.message_channel.send(message).await;
    }
}
