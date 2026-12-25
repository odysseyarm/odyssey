//! Shared state of the tracker central and the [`BleManager`] that spawns one connection task
//! per tracker the dongle connects to.
//!
//! Also holds the advertised-name cache, the per-device relay queues, the
//! active connection list, and the radio that the background scan and connects share.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use defmt::{error, info};
use dongle_link::{Name, Names, Radio};
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, ThreadModeRawMutex};
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_time::Duration;
use odyssey_protocol::v1::{DongleToHost, MAX_DEVICES};
use static_cell::StaticCell;
use trouble_host::Stack;

use crate::DEVICE_LIST_SUBSCRIBED;
use crate::ble::{Transfer, task_slots};
use crate::storage::Settings;

// Counters read when diagnosing link drops and host backpressure.
pub(crate) static DROPPED_DATA_TO_HOST: AtomicU32 = AtomicU32::new(0);
pub(crate) static DISCONNECT_COUNT: AtomicU32 = AtomicU32::new(0);

// L2CAP PSMs for the ATS control and data channels. 0x0080 and up is the
// dynamic LE PSM range.
pub(crate) const L2CAP_PSM_CONTROL: u16 = 0x0080;
pub(crate) const L2CAP_PSM_DATA: u16 = 0x0081;

// Pairing only accepts advertisements whose Manufacturer Specific Data carries
// this company ID followed by one of these product prefixes.
pub(crate) const TARGET_COMPANY_ID: u16 = 1674; // 0x068A Raytac
pub(crate) const PRODUCT_ID_PREFIXES: &[&[u8]] = &[b"ATS", b"ATS-LEG"];

pub(crate) type Uuid = [u8; 6];

static NAMES: BlockingMutex<CriticalSectionRawMutex, RefCell<Names>> =
    BlockingMutex::new(RefCell::new(Names::new()));

/// Notes the name `addr` advertises or was given. Only the dongle's own trackers are kept.
pub(crate) fn update_device_name(addr: [u8; 6], name: Name) {
    NAMES.lock(|names| names.borrow_mut().heard(addr, name));
}

// Wakes the central loop early, when a bond or the pairing changes what it connects to.
pub(crate) static RESTART_CENTRAL: Signal<ThreadModeRawMutex, ()> = Signal::new();

/// How often the dongle and its tracker talk, in microseconds.
pub(crate) const TRACKER_INTERVAL: u64 = 7_500;

/// How often the dongle and an accessory talk, in microseconds. A multiple of
/// [`TRACKER_INTERVAL`], so their turns keep their distance instead of drifting into each other.
pub(crate) const ACCESSORY_INTERVAL: u64 = 30_000;

/// The time that each connection gets for certain when it is due, in microseconds.
pub(crate) const TURN: u32 = 2_500;

// The longest packet takes 1,064 us on the 2M PHY, and 150 us pass after each one. A turn has room
// for one from each side.
const _: () = assert!(TURN >= 2 * (1_064 + 150));
// The tracker and two accessories fit in one interval of the tracker.
const _: () = assert!(3 * TURN as u64 <= TRACKER_INTERVAL);
const _: () = assert!(ACCESSORY_INTERVAL.is_multiple_of(TRACKER_INTERVAL));

/// Shared by the background scan and every task that connects.
pub(crate) static RADIO: Radio<ThreadModeRawMutex> = Radio::new();

/// Pairs with `addr`, seen in pairing mode, if the host is waiting for a tracker.
pub(crate) fn report_scan_address(addr: [u8; 6]) {
    if crate::pairing::found(addr) {
        info!("Pairing: found {:02x}", addr);
        NAMES.lock(|names| names.borrow_mut().track(addr));
    }
}

/// Name last advertised by `addr`, or empty if it has not been seen.
pub(crate) fn get_cached_device_name(addr: &[u8; 6]) -> Name {
    NAMES.lock(|names| names.borrow().get(*addr).cloned().unwrap_or_default())
}

/// Parses the local name (AD type 0x08 shortened or 0x09 complete) from AD
/// structures. Non-printable bytes are dropped.
pub(crate) fn extract_local_name(data: &[u8]) -> heapless::String<32> {
    let mut i = 0;
    while i < data.len() {
        let len = data[i] as usize;
        if len == 0 {
            break;
        }
        if i + 1 + len > data.len() {
            break;
        }
        let ty = data[i + 1];
        if ty == 0x08 || ty == 0x09 {
            let name_bytes = &data[(i + 2)..(i + 1 + len)];
            let mut s: heapless::String<32> = heapless::String::new();
            for &b in name_bytes.iter().take(32) {
                if b >= 0x20 && b < 0x7F {
                    let _ = s.push(b as char);
                }
            }
            return s;
        }
        i += 1 + len;
    }
    heapless::String::new()
}

/// True when the advertisement carries Manufacturer Specific Data with
/// [`TARGET_COMPANY_ID`] and one of [`PRODUCT_ID_PREFIXES`].
pub(crate) fn adv_matches(data: &[u8]) -> bool {
    let mut i = 0;
    while i < data.len() {
        let len = data[i] as usize;
        if len == 0 {
            break;
        }
        if i + 1 + len > data.len() {
            break;
        }
        let ty = data[i + 1];
        if ty == 0xFF {
            let msd = &data[(i + 2)..(i + 1 + len)];
            if msd.len() >= 2 {
                let cid = u16::from_le_bytes([msd[0], msd[1]]);
                if cid == TARGET_COMPANY_ID {
                    if PRODUCT_ID_PREFIXES.is_empty() {
                        return true;
                    }
                    for p in PRODUCT_ID_PREFIXES {
                        if msd.len() >= 2 + p.len() && &msd[2..(2 + p.len())] == *p {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1 + len;
    }
    false
}

pub(crate) type DeviceQueue = Channel<ThreadModeRawMutex, Transfer, 8>;

pub(crate) struct DeviceQueues {
    queues: AsyncMutex<
        ThreadModeRawMutex,
        heapless::LinearMap<Uuid, (&'static DeviceQueue, usize), MAX_DEVICES>,
    >,
}

static QUEUE_POOL: [DeviceQueue; MAX_DEVICES] = {
    const INIT: DeviceQueue = Channel::new();
    [INIT; MAX_DEVICES]
};
static ALLOCATED: AtomicU8 = AtomicU8::new(0);

impl DeviceQueues {
    pub(crate) const fn new() -> Self {
        Self {
            queues: AsyncMutex::new(heapless::LinearMap::new()),
        }
    }

    /// Hands `uuid` a free queue from the pool, emptied of anything left by
    /// the device that held it before.
    pub(crate) async fn register(&self, uuid: &Uuid) -> Option<&'static DeviceQueue> {
        let mut map = self.queues.lock().await;
        if map.contains_key(uuid) {
            return None;
        }

        let mut idx = None;
        for i in 0..MAX_DEVICES {
            let mask = 1u8 << i;
            let current = ALLOCATED.fetch_or(mask, Ordering::AcqRel);
            if (current & mask) == 0 {
                idx = Some(i);
                break;
            }
        }

        let idx = idx?;
        let queue = &QUEUE_POOL[idx];
        queue.clear();
        let _ = map.insert(*uuid, (queue, idx));
        Some(queue)
    }

    pub(crate) async fn get(&self, uuid: &Uuid) -> Option<&'static DeviceQueue> {
        let map = self.queues.lock().await;
        map.get(uuid).map(|(q, _)| *q)
    }

    pub(crate) async fn get_queue(&self, uuid: &Uuid) -> Option<&'static DeviceQueue> {
        self.get(uuid).await
    }

    pub(crate) async fn unregister(&self, uuid: &Uuid) {
        let mut map = self.queues.lock().await;
        if let Some((_, idx)) = map.remove(uuid) {
            let mask = 1u8 << idx;
            ALLOCATED.fetch_and(!mask, Ordering::AcqRel);
        }
    }
}

pub(crate) static DEVICE_QUEUES: StaticCell<DeviceQueues> = StaticCell::new();

pub(crate) struct ActiveConnections {
    connections: AsyncMutex<ThreadModeRawMutex, heapless::LinearMap<Uuid, (), MAX_DEVICES>>,
}

impl ActiveConnections {
    pub(crate) const fn new() -> Self {
        Self {
            connections: AsyncMutex::new(heapless::LinearMap::new()),
        }
    }

    pub(crate) async fn add(&self, uuid: &Uuid) -> bool {
        let mut map = self.connections.lock().await;
        let result = map.insert(*uuid, ()).is_ok();
        drop(map);

        if result && DEVICE_LIST_SUBSCRIBED.load(Ordering::Relaxed) {
            let devices = self.get_all().await;
            let response = DongleToHost::DevicesChanged(devices.into());
            if crate::HOST_RESPONSES.try_send(response).is_err() {
                defmt::warn!("HOST_RESPONSES full, dropped DevicesChanged (add)");
            }
        }

        result
    }

    pub(crate) async fn remove(&self, uuid: &Uuid) {
        let mut map = self.connections.lock().await;
        let removed = map.remove(uuid).is_some();
        drop(map);

        if removed && DEVICE_LIST_SUBSCRIBED.load(Ordering::Relaxed) {
            let devices = self.get_all().await;
            let response = DongleToHost::DevicesChanged(devices.into());
            if crate::HOST_RESPONSES.try_send(response).is_err() {
                defmt::warn!("HOST_RESPONSES full, dropped DevicesChanged (remove)");
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) async fn count(&self) -> usize {
        let map = self.connections.lock().await;
        map.len()
    }

    pub(crate) async fn get_all(&self) -> heapless::Vec<Uuid, MAX_DEVICES> {
        let map = self.connections.lock().await;
        let mut result = heapless::Vec::new();
        for (uuid, _) in map.iter() {
            let _ = result.push(*uuid);
        }
        result
    }
}

pub(crate) static ACTIVE_CONNECTIONS: StaticCell<ActiveConnections> = StaticCell::new();

/// Runs the connection task of the paired tracker, or of the one being paired.
pub(crate) struct BleManager {
    device_packets: &'static crate::ble::DevicePacketChannel,
    device_queues: &'static DeviceQueues,
    settings: &'static Settings,
    active_connections: &'static ActiveConnections,
    stack: &'static Stack<'static, crate::Controller, crate::Pool>,
    spawner: embassy_executor::Spawner,
}

impl BleManager {
    pub(crate) fn new(
        device_packets: &'static crate::ble::DevicePacketChannel,
        device_queues: &'static DeviceQueues,
        settings: &'static Settings,
        active_connections: &'static ActiveConnections,
        stack: &'static Stack<'static, crate::Controller, crate::Pool>,
        spawner: embassy_executor::Spawner,
    ) -> Self {
        info!("BleManager::new called");
        Self {
            device_packets,
            device_queues,
            settings,
            active_connections,
            stack,
            spawner,
        }
    }

    /// Every 2 s, or on [`RESTART_CENTRAL`], works out which tracker to connect
    /// to, stops the task of any other one, and spawns a task for the target
    /// once the task before it has exited.
    pub(crate) async fn run(&mut self) -> ! {
        let mut ready = false;
        info!("Starting BLE central manager");

        loop {
            let target = crate::pairing::target(self.settings.bonded_address().await);
            let targets = target.as_slice();
            NAMES.lock(|names| names.borrow_mut().retain(targets));
            task_slots::stop_untargeted(targets);

            for addr in targets {
                // A task that stops signals RESTART_CENTRAL once its slot is free.
                let Some(slot) = task_slots::claim(*addr) else {
                    continue;
                };
                info!("Spawning device task for {:02x}", *addr);
                match crate::ble::device_task::device_connection_task(
                    self.stack,
                    self.device_packets,
                    self.active_connections,
                    self.device_queues,
                    self.settings,
                    slot,
                    trouble_host::prelude::BdAddr::new(*addr),
                ) {
                    Ok(token) => {
                        self.spawner.spawn(token);
                        info!("Device task spawned for {:02x}", *addr);
                    }
                    Err(_) => {
                        task_slots::release(slot);
                        error!("Failed to spawn device task for {:02x} (pool full)", *addr);
                    }
                }
            }
            if !ready {
                crate::usb::publish_startup("Bluetooth manager started");
                crate::BLE_STARTED.signal(());
                ready = true;
            }

            let _ =
                embassy_time::with_timeout(Duration::from_secs(2), RESTART_CENTRAL.wait()).await;
        }
    }
}
