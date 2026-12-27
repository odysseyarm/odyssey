//! State every device task shares: the outboxes to the server, the user's calibrations,
//! offsets, and the table of running handlers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use arc_swap::ArcSwap;
use arrayvec::ArrayVec;
use nalgebra::{Isometry3, Translation3};
use odyssey_common::ScreenCalibration;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::events::{DeviceEvent, DeviceEventKind, Event};
use tokio::sync::{Mutex, broadcast, mpsc};

use super::messages::{DeviceTaskMessage, Message};
use super::tracking::{ReplacedZero, ZeroBasis};
use crate::screen_group_store::ScreenGroupStore;

/// BLE address (or, for wired units, the device UUID that stands in for it).
pub(super) type DeviceAddress = [u8; 6];

/// One slot per screen id, `0..=MAX_SCREEN_ID`.
const SCREEN_SLOTS: usize = (odyssey_common::MAX_SCREEN_ID + 1) as usize;

pub(super) type ScreenCalibrationList = ArrayVec<(u8, ScreenCalibration<f32>), SCREEN_SLOTS>;

/// Screen calibrations, swapped atomically by the server when the user recalibrates.
pub(super) type ScreenCalibrations = Arc<ArcSwap<ScreenCalibrationList>>;

/// Saved zero offsets keyed by device UUID.
pub(super) type DeviceOffsets = Arc<Mutex<HashMap<DeviceAddress, Isometry3<f32>>>>;

/// The sight offset of each tracker whose zero was removed, for its next zero. A zero has its own.
pub(super) type SightOffsets = Arc<Mutex<HashMap<DeviceAddress, Translation3<f32>>>>;

/// How the zero of each tracker that disconnected was taken, for when it comes back.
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
    pub(crate) device_offsets: DeviceOffsets,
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

/// A running per-device handler task and the channel that reaches it.
#[derive(Debug)]
pub(super) struct RunningDevice {
    pub(super) commands: mpsc::Sender<DeviceTaskMessage>,
    pub(super) task: tokio::task::JoinHandle<()>,
    /// Whether the handler has the unit's cable or is about to get it, so that no scan opens the
    /// unit again. The scan sets it when it queues the cable, and the handler when it attaches or
    /// loses one.
    pub(super) cable_in_use: Arc<AtomicBool>,
}

impl Drop for RunningDevice {
    fn drop(&mut self) {
        // A dropped manager or a replaced slot must not detach a handler that
        // still owns USB streams and event broadcasters.
        self.task.abort();
    }
}

/// Handler tasks by device UUID, shared between the USB scan loop and every hub manager.
pub(super) type DeviceHandles = Arc<Mutex<HashMap<DeviceAddress, RunningDevice>>>;

impl DeviceTaskContext {
    pub(super) fn new(
        message_channel: mpsc::Sender<Message>,
        event_sender: broadcast::Sender<Event>,
        saved: SavedSettings,
    ) -> Self {
        let SavedSettings {
            screen_calibrations,
            screen_groups,
            device_offsets,
            sight_offsets,
            screens_dir,
        } = saved;
        Self {
            message_channel,
            screen_calibrations,
            screen_groups,
            device_offsets,
            sight_offsets,
            zero_bases: Arc::default(),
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

    /// Ends the undo of the last reset or removal of a tracker's zero, and returns what it would
    /// have put back.
    pub(super) async fn take_replaced_zero(&self, uuid: DeviceAddress) -> Option<ReplacedZero> {
        self.replaced_zeros.lock().await.remove(&uuid)
    }

    /// Tells the server's device list about a change. The list outlives every task, so a
    /// failed send only happens during shutdown and is ignored.
    pub(super) async fn send_message(&self, message: Message) {
        let _ = self.message_channel.send(message).await;
    }
}
