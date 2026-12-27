//! Flash-backed settings (tracker bond and name, and accessory bonds) stored with cfg-noodle.

mod settings_region {
    unsafe extern "C" {
        static __settings_start: u32;
        static __settings_end: u32;
    }
    pub(crate) fn get_settings_region() -> core::ops::Range<u32> {
        let s = core::ptr::addr_of!(__settings_start) as u32;
        let e = core::ptr::addr_of!(__settings_end) as u32;
        s..e
    }
}

use core::sync::atomic::{AtomicBool, Ordering};

use bt_hci::param::BdAddr;
use cfg_noodle::flash::Flash;
use cfg_noodle::minicbor::{CborLen, Decode, Encode};
use cfg_noodle::mutex::raw_impls::cs::CriticalSectionRawMutex as NoodleRawMutex;
use cfg_noodle::sequential_storage::cache::{Cache, Uncached};
use cfg_noodle::{NdlDataStorage, StorageList, StorageListNode};
use defmt::{info, unwrap};
use dongle_link::bonds;
use embassy_executor::Spawner;
use embassy_futures::join::join3;
use embassy_futures::select::{Either, select};
use embassy_nrf::nvmc::PAGE_SIZE;
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, ThreadModeRawMutex};
use embassy_sync::channel::Channel;
use embassy_sync::mutex::Mutex as AsyncMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer, WithTimeout};
use odyssey_protocol::accessory::{ACCESSORY_CAPACITY, BOND_CAPACITY};
pub(crate) use settings_region::get_settings_region;
use static_cell::StaticCell;

use crate::nvmc_flash::SharedFlash;

pub(crate) static LIST: StorageList<NoodleRawMutex> = StorageList::new();

static NODE_BONDS: StorageListNode<BondsSettings> = StorageListNode::new("settings/bonds");
static NODE_ACCESSORY_BONDS: StorageListNode<AccessoryBondsSettings> =
    StorageListNode::new("settings/accessory_bonds");
static COMMIT_PENDING: AtomicBool = AtomicBool::new(false);
static COMMIT_RESULT: Signal<ThreadModeRawMutex, Result<(), ()>> = Signal::new();
static COMMIT_LOCK: AsyncMutex<ThreadModeRawMutex, ()> = AsyncMutex::new(());
/// Bonds to store, with the accessory's slot and a token for the result.
static ACCESSORY_STORES: Channel<ThreadModeRawMutex, (BondData, usize, u64), ACCESSORY_CAPACITY> =
    Channel::new();
/// The result for each accessory slot.
static ACCESSORY_STORE_RESULTS: [Signal<ThreadModeRawMutex, (u64, Result<(), ()>)>;
    ACCESSORY_CAPACITY] = [const { Signal::new() }; ACCESSORY_CAPACITY];

pub(crate) async fn persist_accessory_bond(
    bond: BondData,
    slot: usize,
    token: u64,
) -> Result<(), ()> {
    ACCESSORY_STORES
        .try_send((bond, slot, token))
        .map_err(|_| ())?;
    loop {
        let (completed, result) = ACCESSORY_STORE_RESULTS[slot].wait().await;
        if completed == token {
            return result;
        }
    }
}

#[embassy_executor::task]
pub async fn accessory_bond_worker(settings: &'static Settings) {
    loop {
        let (bond, slot, token) = ACCESSORY_STORES.receive().await;
        let result = settings.store_accessory_bond(bond).await;
        ACCESSORY_STORE_RESULTS[slot].signal((token, result));
    }
}

#[derive(Debug, Clone, Encode, Decode, CborLen)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cbor(map)]
pub(crate) struct AccessoryBondsSettings {
    #[n(0)]
    pub slots: [Option<BondData>; BOND_CAPACITY],
}

impl Default for AccessoryBondsSettings {
    fn default() -> Self {
        Self {
            slots: [None; BOND_CAPACITY],
        }
    }
}
static NODE_DEVICE_NAMES: StorageListNode<DeviceNamesSettings> =
    StorageListNode::new("settings/device_names");

static SETTINGS_FLUSH: Signal<CriticalSectionRawMutex, ()> = Signal::new();

// Flash goes through nrf_mpsl::Flash so NVMC operations do not collide with
// radio events.

pub(crate) static SETTINGS_CELL: StaticCell<Settings> = StaticCell::new();

type NoCache = Cache<Uncached, Uncached, Uncached>;

// cfg-noodle's scratch buffer is static. On the task stack it would overflow.
const STORAGE_BUF_SIZE: usize = <Flash<SharedFlash, NoCache> as NdlDataStorage>::MAX_ELEM_SIZE;
static STORAGE_BUF: StaticCell<[u8; STORAGE_BUF_SIZE]> = StaticCell::new();
static STORAGE_FLASH: StaticCell<Flash<SharedFlash, NoCache>> = StaticCell::new();

/// One device's bond: address, LTK, IRK and security level.
pub(crate) type BondData = odyssey_protocol::control::BondEntry;

/// Places for trackers in flash. Earlier firmware paired with up to three. The number stays,
/// because a record with another one does not decode, and the dongle would forget its tracker.
const STORED_TRACKERS: usize = 3;

/// The paired tracker's bond, in the first place that is taken.
#[derive(Debug, Clone, Default, Encode, Decode, CborLen)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cbor(map)]
struct BondsSettings {
    #[n(0)]
    slots: [Option<BondData>; STORED_TRACKERS],
}

impl From<Option<BondData>> for BondsSettings {
    fn from(tracker: Option<BondData>) -> Self {
        Self {
            slots: [tracker, None, None],
        }
    }
}

/// A device's BLE address and its UTF-8 name, up to 32 bytes.
#[derive(Debug, Clone, Copy, Encode, Decode, CborLen)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cbor(map)]
pub(crate) struct DeviceNameEntry {
    #[n(0)]
    pub bd_addr: [u8; 6],
    #[n(1)]
    pub name_bytes: [u8; 32],
    #[n(2)]
    pub name_len: u8,
}

impl DeviceNameEntry {
    pub(crate) fn new(bd_addr: [u8; 6], name: &heapless::String<32>) -> Self {
        let mut name_bytes = [0; 32];
        name_bytes[..name.len()].copy_from_slice(name.as_bytes());
        Self {
            bd_addr,
            name_bytes,
            name_len: name.len() as u8,
        }
    }

    pub(crate) fn name(&self) -> heapless::String<32> {
        let len = self.name_len.min(32) as usize;
        let mut s = heapless::String::new();
        if let Ok(text) = core::str::from_utf8(&self.name_bytes[..len]) {
            for c in text.chars().take(32) {
                let _ = s.push(c);
            }
        }
        s
    }
}

/// The paired tracker's name, in the first place that is taken.
#[derive(Debug, Clone, Default, Encode, Decode, CborLen)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[cbor(map)]
struct DeviceNamesSettings {
    #[n(0)]
    entries: [Option<DeviceNameEntry>; STORED_TRACKERS],
}

impl From<Option<DeviceNameEntry>> for DeviceNamesSettings {
    fn from(name: Option<DeviceNameEntry>) -> Self {
        Self {
            entries: [name, None, None],
        }
    }
}

#[embassy_executor::task]
async fn settings_worker(
    flash_dev: SharedFlash,
    region: core::ops::Range<u32>,
    auto_interval: Duration,
) {
    let flash = STORAGE_FLASH.init(Flash::new(flash_dev, region, Cache::new_uncached()));

    // Static rather than on the task stack, which it would overflow.
    let buffer = STORAGE_BUF.init([0u8; STORAGE_BUF_SIZE]);

    loop {
        let write_fut = async {
            let wait_write = async {
                LIST.needs_write().await;
                loop {
                    if LIST
                        .needs_write()
                        .with_timeout(Duration::from_millis(1000))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            };
            // Wakes on a queued write or an explicit flush.
            match select(wait_write, SETTINGS_FLUSH.wait()).await {
                Either::First(_) => {}
                Either::Second(_) => {}
            }
        };

        // Flushes eventually even if nothing signals.
        let tick_fut = Timer::after(auto_interval);

        match select(LIST.needs_read(), select(write_fut, tick_fut)).await {
            Either::First(()) => {
                defmt::debug!("Storage: starting process_reads");
                match LIST.process_reads(&mut *flash, &mut buffer[..]).await {
                    Ok(rpt) => defmt::debug!("process_reads ok: {:?}", rpt),
                    Err(e) => defmt::error!("process_reads err: {:?}", e),
                }
                defmt::debug!("Storage: finished process_reads");
            }
            Either::Second(Either::First(_) | Either::Second(_)) => {
                defmt::debug!("Storage: starting process_writes (triggered by write/tick)");
                let commit_started = COMMIT_PENDING.swap(false, Ordering::AcqRel);
                let write_result = LIST.process_writes(&mut *flash, &mut buffer[..]).await;
                match &write_result {
                    Ok(rpt) => defmt::debug!("process_writes ok: {:?}", rpt),
                    Err(e) => defmt::error!("process_writes err: {:?}", e),
                }
                defmt::debug!("Storage: finished process_writes");

                defmt::debug!("Storage: starting process_garbage");
                match LIST.process_garbage(&mut *flash, &mut buffer[..]).await {
                    Ok(rpt) => defmt::trace!("process_garbage ok: {:?}", rpt),
                    Err(e) => defmt::error!("process_garbage err: {:?}", e),
                }
                defmt::debug!("Storage: finished process_garbage");

                let committed = if write_result.is_err() {
                    LIST.process_writes(&mut *flash, &mut buffer[..])
                        .await
                        .is_ok()
                } else {
                    true
                };
                if commit_started {
                    COMMIT_RESULT.signal(if committed { Ok(()) } else { Err(()) });
                }
            }
        }
    }
}

#[inline]
pub(crate) fn settings_flush_now() {
    SETTINGS_FLUSH.signal(());
}

pub(crate) async fn commit_settings() -> Result<(), ()> {
    let _commit = COMMIT_LOCK.lock().await;
    COMMIT_RESULT.reset();
    COMMIT_PENDING.store(true, Ordering::Release);
    settings_flush_now();
    COMMIT_RESULT.wait().await
}

pub(crate) struct Settings {
    tracker: AsyncMutex<ThreadModeRawMutex, Option<BondData>>,
    tracker_name: AsyncMutex<ThreadModeRawMutex, Option<DeviceNameEntry>>,
    accessory_bonds: AsyncMutex<ThreadModeRawMutex, AccessoryBondsSettings>,
}

impl Settings {
    pub(crate) async fn get_accessory_bonds(&self) -> AccessoryBondsSettings {
        self.accessory_bonds.lock().await.clone()
    }

    pub(crate) async fn get_accessory_bond(&self, address: [u8; 6]) -> Option<BondData> {
        self.accessory_bonds
            .lock()
            .await
            .slots
            .iter()
            .flatten()
            .find(|b| b.bd_addr == address)
            .copied()
    }

    async fn store_accessory_bond(&self, bond: BondData) -> Result<(), ()> {
        let mut saved = self.accessory_bonds.lock().await;
        let mut next = saved.clone();
        bonds::store(&mut next.slots, bond, |known| known.bd_addr == bond.bd_addr)
            .map_err(|bonds::Full| ())?;
        Self::write_accessory_bonds(&mut saved, next).await
    }

    /// Removes the bond with the accessory at `address` from flash. Returns whether there was one.
    ///
    /// # Errors
    ///
    /// Returns `Err` when the write fails. The bond stays.
    pub(crate) async fn remove_accessory_bond(&self, address: [u8; 6]) -> Result<bool, ()> {
        let mut saved = self.accessory_bonds.lock().await;
        let mut next = saved.clone();
        if !bonds::remove(&mut next.slots, |known| known.bd_addr == address) {
            return Ok(false);
        }
        Self::write_accessory_bonds(&mut saved, next).await?;
        Ok(true)
    }

    /// Writes `next` to flash in place of `saved`, which stays if that fails.
    async fn write_accessory_bonds(
        saved: &mut AccessoryBondsSettings,
        next: AccessoryBondsSettings,
    ) -> Result<(), ()> {
        let mut node = NODE_ACCESSORY_BONDS.attach(&LIST).await.map_err(|_| ())?;
        node.write(&next).await.map_err(|_| ())?;
        let result = commit_settings().await;
        if result.is_ok() {
            *saved = next;
            Ok(())
        } else {
            node.write(saved).await.map_err(|_| ())?;
            settings_flush_now();
            Err(())
        }
    }

    /// The paired tracker's bond.
    pub(crate) async fn tracker(&self) -> Option<BondData> {
        *self.tracker.lock().await
    }

    pub(crate) async fn bonded_address(&self) -> Option<[u8; 6]> {
        self.tracker().await.map(|bond| bond.bd_addr)
    }

    /// The bond for `bd_addr`, if it is the paired tracker's.
    pub(crate) async fn get_bond(&self, bd_addr: BdAddr) -> Option<BondData> {
        self.tracker()
            .await
            .filter(|bond| bond.bd_addr == bd_addr.into_inner())
    }

    /// Writes `bond` to flash in place of the one before it, which it returns.
    ///
    /// # Errors
    ///
    /// Returns `Err` when the write fails. The bond before it stays.
    pub(crate) async fn store_tracker(&self, bond: BondData) -> Result<Option<BondData>, ()> {
        let mut saved = self.tracker.lock().await;
        let mut node = NODE_BONDS.attach(&LIST).await.map_err(|_| ())?;
        node.write(&Some(bond).into()).await.map_err(|_| ())?;
        if commit_settings().await.is_ok() {
            Ok(saved.replace(bond))
        } else {
            node.write(&(*saved).into()).await.map_err(|_| ())?;
            settings_flush_now();
            Err(())
        }
    }

    /// Forgets the paired tracker. [`commit_settings`] tells when that is in flash.
    ///
    /// # Errors
    ///
    /// Returns `Err` when the change can't be stored. The tracker is back after a restart.
    pub(crate) async fn clear_tracker(&self) -> Result<(), ()> {
        // Held to the end, because a node can be attached only once at a time.
        let mut saved = self.tracker.lock().await;
        *saved = None;
        let mut node = NODE_BONDS.attach(&LIST).await.map_err(|_| ())?;
        node.write(&BondsSettings::default())
            .await
            .map_err(|_| ())?;
        settings_flush_now();
        Ok(())
    }

    /// Stores the paired tracker's name, or `None` for no name.
    ///
    /// # Errors
    ///
    /// Returns `Err` when the name can't be stored. The one before it is back after a restart.
    pub(crate) async fn set_tracker_name(&self, name: Option<DeviceNameEntry>) -> Result<(), ()> {
        let mut saved = self.tracker_name.lock().await;
        *saved = name;
        let mut node = NODE_DEVICE_NAMES.attach(&LIST).await.map_err(|_| ())?;
        node.write(&name.into()).await.map_err(|_| ())?;
        settings_flush_now();
        Ok(())
    }

    /// The stored name of `bd_addr`, or empty if there is none.
    pub(crate) async fn tracker_name(&self, bd_addr: &[u8; 6]) -> heapless::String<32> {
        let name = self
            .tracker_name
            .lock()
            .await
            .filter(|entry| entry.bd_addr == *bd_addr)
            .map(|entry| entry.name())
            .unwrap_or_default();
        defmt::info!("Stored name of {:02x}: {=str}", bd_addr, name.as_str());
        name
    }
}

/// Spawns the flash worker and loads bonds and names. Call once.
///
/// # Panics
///
/// Panics if the linker-provided settings region is smaller than two flash
/// pages, or if called twice.
pub(crate) async fn init_settings(
    spawner: &Spawner,
    flash_dev: SharedFlash,
) -> &'static mut Settings {
    let region = get_settings_region();
    assert!((region.end - region.start) as usize >= 2 * PAGE_SIZE);

    info!(
        "Initializing settings at 0x{:08x}..0x{:08x}",
        region.start, region.end
    );
    info!(
        "cfg-noodle MAX_ELEM_SIZE={}, buf_size={}",
        STORAGE_BUF_SIZE, STORAGE_BUF_SIZE
    );

    // Spawn the worker before attaching nodes so it can service their initial reads.
    // Periodic write pass every 10 s.
    spawner.spawn(unwrap!(settings_worker(
        flash_dev,
        region.clone(),
        Duration::from_secs(10),
    )));

    // Attached together so one flash read serves all three.
    let (h_bonds, h_device_names, h_accessory_bonds) = join3(
        NODE_BONDS.attach_with_default(&LIST, BondsSettings::default),
        NODE_DEVICE_NAMES.attach_with_default(&LIST, DeviceNamesSettings::default),
        NODE_ACCESSORY_BONDS.attach_with_default(&LIST, AccessoryBondsSettings::default),
    )
    .await;
    let (h_bonds, h_device_names, h_accessory_bonds) = (
        h_bonds.unwrap(),
        h_device_names.unwrap(),
        h_accessory_bonds.unwrap(),
    );

    let tracker = h_bonds.load().slots.into_iter().flatten().next();
    let tracker_name = tracker.and_then(|bond| {
        let mut names = h_device_names.load().entries.into_iter().flatten();
        names.find(|name| name.bd_addr == bond.bd_addr)
    });
    info!("Loaded a tracker bond from flash: {}", tracker.is_some());

    let settings = Settings {
        tracker: AsyncMutex::new(tracker),
        tracker_name: AsyncMutex::new(tracker_name),
        accessory_bonds: AsyncMutex::new(h_accessory_bonds.load()),
    };

    SETTINGS_CELL.init(settings)
}
