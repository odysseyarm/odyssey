//! Settings backed by cfg-noodle. The object-mode task exclusively owns the
//! initialized settings. External persistence callbacks borrow general settings
//! from that owner and never build a second mutable reference.

mod settings_region {
    unsafe extern "C" {
        static __settings_start: u32;
        static __settings_end: u32;
    }
    /// Since: Odyssey Desktop 0.7.0.
    pub fn get_settings_region() -> core::ops::Range<u32> {
        let s = core::ptr::addr_of!(__settings_start) as u32;
        let e = core::ptr::addr_of!(__settings_end) as u32;
        s..e
    }
}

use core::convert::Infallible;
use core::sync::atomic::{AtomicPtr, AtomicU16, Ordering};

use cfg_noodle::flash::Flash;
use cfg_noodle::minicbor::{CborLen, Decode, Encode};
use cfg_noodle::mutex::raw_impls::cs::CriticalSectionRawMutex as NoodleRawMutex;
use cfg_noodle::sequential_storage::cache::NoCache;
use cfg_noodle::{StorageList, StorageListNode};
use defmt::Format;
use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_nrf::nvmc::{Nvmc, PAGE_SIZE};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer, WithTimeout as _};
use embedded_hal_bus::spi::DeviceError;
use odyssey_protocol::wire::{CameraCalibrationParams, StereoCalibrationParams};
use paj7025::Paj7025Error;
/// Since: Odyssey Desktop 0.7.0.
pub use settings_region::get_settings_region;
use static_cell::StaticCell;

use crate::Paj;

/// Since: Odyssey Desktop 0.7.0.
pub static LIST: StorageList<NoodleRawMutex> = StorageList::new();

/// StorageList in use, this module's own LIST or an external one. Set by
/// init_settings or init_legacy_settings.
static ACTIVE_LIST: AtomicPtr<StorageList<NoodleRawMutex>> = AtomicPtr::new(core::ptr::null_mut());

/// Flush function: this module's settings_flush_now or an external one (e.g.
/// from atslite-common).
static FLUSH_FN: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// Persists general settings to flash. Boards that delegate general settings to
/// another crate must register it (legacy atslite delegates to atslite-common).
static GENERAL_WRITE_FN: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// Since: Odyssey Desktop 0.7.0.
pub fn register_general_write_fn(f: fn(&GeneralSettings)) {
    GENERAL_WRITE_FN.store(f as *mut (), Ordering::Release);
}

fn active_list() -> &'static StorageList<NoodleRawMutex> {
    let ptr = ACTIVE_LIST.load(Ordering::Acquire);
    assert!(!ptr.is_null(), "settings not initialized");
    // SAFETY: set_active publishes a live `'static` StorageList pointer with Release ordering.
    unsafe { &*ptr }
}

fn flush() {
    let ptr = FLUSH_FN.load(Ordering::Acquire);
    assert!(!ptr.is_null(), "settings not initialized");
    // SAFETY: set_active publishes only a `fn()` pointer with Release ordering.
    let f: fn() = unsafe { core::mem::transmute(ptr) };
    f();
}

static NODE_PAJS: StorageListNode<PajsSettings> = StorageListNode::new("settings/pajs");
static NODE_GENERAL: StorageListNode<GeneralSettings> = StorageListNode::new("settings/general");
static NODE_TRANSIENT: StorageListNode<TransientSettings> =
    StorageListNode::new("settings/transient");

static NODE_BLE_BOND: StorageListNode<BleBondSettings> = StorageListNode::new("settings/ble_bond");

static SETTINGS_FLUSH: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static SETTINGS_SETTLED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static SETTINGS_CELL: StaticCell<Settings> = StaticCell::new();

static ACCEL_ODR: AtomicU16 = AtomicU16::new(100);

/// Since: Odyssey Desktop 0.7.0.
pub fn accel_odr() -> u16 {
    ACCEL_ODR.load(Ordering::Relaxed)
}

/// Since: Odyssey Desktop 0.7.0.
pub fn set_accel_odr(odr: u16) {
    ACCEL_ODR.store(odr, Ordering::Relaxed);
}

#[embassy_executor::task]
async fn settings_worker(
    flash_dev: embassy_embedded_hal::adapter::BlockingAsync<Nvmc<'static>>,
    region: core::ops::Range<u32>,
    auto_interval: Duration,
) {
    let mut flash = Flash::new(flash_dev, region, NoCache::new());

    let mut buffer = [0u8; 4080];

    loop {
        let read_fut = async {
            LIST.needs_read().await;
            loop {
                if LIST
                    .needs_read()
                    .with_timeout(Duration::from_millis(100))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        };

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
            // Wake on a queued write or an explicit flush.
            match select(wait_write, SETTINGS_FLUSH.wait()).await {
                Either::First(_) => {}
                Either::Second(_) => {}
            }
        };

        // A periodic tick flushes data even without a signal.
        let tick_fut = Timer::after(auto_interval);

        match select(read_fut, select(write_fut, tick_fut)).await {
            Either::First(_) => {
                let start = Instant::now();
                match LIST.process_reads(&mut flash, &mut buffer).await {
                    Ok(rpt) => defmt::debug!("process_reads ok: {:?}", rpt),
                    Err(e) => defmt::error!("process_reads err: {:?}", e),
                }
                defmt::trace!("reads in {:?}", start.elapsed());
            }
            Either::Second(Either::First(_)) | Either::Second(Either::Second(_)) => {
                let start = Instant::now();
                match LIST.process_writes(&mut flash, &mut buffer).await {
                    Ok(rpt) => defmt::debug!("process_writes ok: {:?}", rpt),
                    Err(e) => defmt::debug!("process_writes err: {:?}", e),
                }
                defmt::trace!("writes in {:?}", start.elapsed());

                let start = Instant::now();
                match LIST.process_garbage(&mut flash, &mut buffer).await {
                    Ok(rpt) => defmt::trace!("process_garbage ok: {:?}", rpt),
                    Err(e) => defmt::error!("process_garbage err: {:?}", e),
                }
                defmt::trace!("gc in {:?}", start.elapsed());
                SETTINGS_SETTLED.signal(());
            }
        }
    }
}

/// Since: Odyssey Desktop 0.7.0.
#[inline]
pub fn settings_flush_now() {
    SETTINGS_FLUSH.signal(());
}

/// Waits for the VM's settings worker to finish a write pass before resetting.
pub async fn settings_wait_settled(timeout: Duration) {
    SETTINGS_SETTLED.reset();
    settings_flush_now();
    if embassy_time::with_timeout(timeout, SETTINGS_SETTLED.wait())
        .await
        .is_err()
    {
        defmt::warn!("settings did not settle within {:?}, continuing", timeout);
    }
}

fn set_active(list: &'static StorageList<NoodleRawMutex>, flush_fn: fn()) {
    ACTIVE_LIST.store(list as *const _ as *mut _, Ordering::Release);
    FLUSH_FN.store(flush_fn as *mut (), Ordering::Release);
}

/// Self-contained init that spawns its own worker on this module's LIST, for
/// boards that share no settings infrastructure with another crate (the VM).
///
/// Since: Odyssey Desktop 0.7.0.
pub async fn init_settings(
    spawner: &Spawner,
    flash_dev: embassy_embedded_hal::adapter::BlockingAsync<Nvmc<'static>>,
    pajr2: &mut Paj<'_>,
    pajr3: &mut Paj<'_>,
) -> Result<&'static mut Settings, Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>>
{
    let region = get_settings_region();
    defmt::info!(
        "[settings] Settings flash region: {:#010x}..{:#010x} (size={}KB)",
        region.start,
        region.end,
        (region.end - region.start) / 1024
    );
    assert!((region.end - region.start) as usize >= 2 * PAGE_SIZE);

    spawner.spawn(settings_worker(flash_dev, region.clone(), Duration::from_secs(10)).unwrap());

    set_active(&LIST, settings_flush_now);

    // Nodes start from defaults. The worker hydrates them.
    let h_pajs = NODE_PAJS
        .attach_with_default(&LIST, PajsSettings::default)
        .await
        .unwrap();
    let h_general = NODE_GENERAL
        .attach_with_default(&LIST, GeneralSettings::default)
        .await
        .unwrap();
    let h_transient = NODE_TRANSIENT
        .attach_with_default(&LIST, TransientSettings::default)
        .await
        .unwrap();

    let h_ble_bond = NODE_BLE_BOND
        .attach_with_default(&LIST, BleBondSettings::default)
        .await
        .unwrap();

    let pajs = h_pajs.load();
    let general = {
        let g = h_general.load();
        ACCEL_ODR.store(g.accel_config.accel_odr, Ordering::Relaxed);
        g
    };
    let transient = h_transient.load();
    let ble_bond = h_ble_bond.load();

    let s = Settings {
        pajs,
        general,
        transient,
        ble_bond,
    };

    s.apply(pajr2, pajr3).await?;
    Ok(SETTINGS_CELL.init(s))
}

/// Attaches the legacy settings nodes to an external StorageList (e.g. from
/// atslite-common). The caller must already run the worker on that list. No
/// worker is spawned and the BLE bond is left to the external crate.
///
/// Since: Odyssey Desktop 0.7.0.
pub async fn init_legacy_settings(
    list: &'static StorageList<NoodleRawMutex>,
    flush_fn: fn(),
    pajr2: &mut Paj<'_>,
    pajr3: &mut Paj<'_>,
) -> Result<&'static mut Settings, Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>>
{
    set_active(list, flush_fn);

    let h_pajs = NODE_PAJS
        .attach_with_default(list, PajsSettings::default)
        .await
        .unwrap();
    // NODE_GENERAL belongs to atslite-common ("settings/general"). The caller
    // fills general settings from it after init_board_nodes.
    let h_transient = NODE_TRANSIENT
        .attach_with_default(list, TransientSettings::default)
        .await
        .unwrap();

    let pajs = h_pajs.load();
    let general = GeneralSettings::default(); // caller fills this from atslite-common
    let transient = h_transient.load();

    let s = Settings {
        pajs,
        general,
        transient,
        // The external crate owns the BLE bond. This is a placeholder.
        ble_bond: BleBondSettings::default(),
    };

    s.apply(pajr2, pajr3).await?;
    Ok(SETTINGS_CELL.init(s))
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug)]
pub struct Settings {
    /// Since: Odyssey Desktop 0.7.0.
    pub pajs: PajsSettings,
    /// Since: Odyssey Desktop 0.7.0.
    pub general: GeneralSettings,
    /// Since: Odyssey Desktop 0.7.0.
    pub transient: TransientSettings,
    /// Since: Odyssey Desktop 0.7.0.
    pub ble_bond: BleBondSettings,
}

impl Settings {
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn apply(
        &self,
        pajr2: &mut Paj<'_>,
        pajr3: &mut Paj<'_>,
    ) -> Result<(), Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>> {
        self.pajs.apply(pajr2, pajr3).await
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub fn write(&self) {
        let list = active_list();
        embassy_futures::block_on(async {
            let mut hp = NODE_PAJS.attach(list).await.unwrap();
            hp.write(&self.pajs).await.unwrap();
        });
        // General settings may be owned by an external crate (e.g. atslite-common on legacy).
        let gw_ptr = GENERAL_WRITE_FN.load(Ordering::Acquire);
        if !gw_ptr.is_null() {
            // SAFETY: register_general_write_fn stores only this function-pointer type.
            let f: fn(&GeneralSettings) = unsafe { core::mem::transmute(gw_ptr) };
            f(&self.general);
        } else {
            embassy_futures::block_on(async {
                let mut hg = NODE_GENERAL.attach(list).await.unwrap();
                hg.write(&self.general).await.unwrap();
            });
        }
        flush();
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub fn transient_write(&self) {
        let list = active_list();
        embassy_futures::block_on(async {
            let mut ht = NODE_TRANSIENT.attach(list).await.unwrap();
            ht.write(&self.transient).await.unwrap();
        });
        flush();
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub fn ble_bond_write(&self) {
        let list = active_list();
        embassy_futures::block_on(async {
            let mut hb = NODE_BLE_BOND.attach(list).await.unwrap();
            hb.write(&self.ble_bond).await.unwrap();
        });
        flush();
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub fn ble_bond_clear(&mut self) {
        self.ble_bond = BleBondSettings::default();
        let list = active_list();
        embassy_futures::block_on(async {
            let mut hb = NODE_BLE_BOND.attach(list).await.unwrap();
            hb.write(&self.ble_bond).await.unwrap();
        });
        flush();
    }
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct PajSettings {
    /// Since: Odyssey Desktop 0.7.0.
    #[n(0)]
    pub frame_period: u32,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(1)]
    pub area_threshold_max: u16,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(2)]
    pub exposure_time: u16,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(3)]
    pub resolution_x: u16,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(4)]
    pub resolution_y: u16,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(5)]
    pub area_threshold_min: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(6)]
    pub brightness_threshold: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(7)]
    pub frame_subtraction: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(8)]
    pub gain_1: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(9)]
    pub gain_2: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(10)]
    pub max_object_cnt: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(11)]
    pub noise_threshold: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(12)]
    pub operation_mode: u8,
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct PajsSettings(#[n(0)] pub PajSettings, #[n(1)] pub PajSettings);

impl Default for PajsSettings {
    fn default() -> Self {
        Self(
            PajSettings {
                area_threshold_max: 9605,
                area_threshold_min: 10,
                brightness_threshold: 110,
                exposure_time: 8192,
                frame_period: 49780,
                frame_subtraction: 0,
                gain_1: 16,
                gain_2: 0,
                max_object_cnt: 16,
                noise_threshold: 15,
                operation_mode: 0,
                resolution_x: 4095,
                resolution_y: 4095,
            },
            PajSettings {
                area_threshold_max: 9605,
                area_threshold_min: 5,
                brightness_threshold: 110,
                exposure_time: 11365,
                frame_period: 49780,
                frame_subtraction: 0,
                gain_1: 8,
                gain_2: 3,
                max_object_cnt: 16,
                noise_threshold: 15,
                operation_mode: 0,
                resolution_x: 4095,
                resolution_y: 4095,
            },
        )
    }
}

async fn paj_apply_settings(
    paj: &mut Paj<'_>,
    s: &PajSettings,
) -> Result<(), Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>> {
    paj.ll
        .control()
        .bank_0()
        .cmd_oahb()
        .write_async(|x| x.set_value(s.area_threshold_max))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .cmd_oalb()
        .write_async(|x| x.set_value(s.area_threshold_min))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .cmd_thd()
        .write_async(|x| x.set_value(s.brightness_threshold))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .b_expo()
        .write_async(|x| x.set_value(s.exposure_time))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .cmd_frame_period()
        .write_async(|x| x.set_value(s.frame_period))
        .await?;
    paj.ll
        .control()
        .bank_0()
        .cmd_frame_subtraction_on()
        .write_async(|x| x.set_value(s.frame_subtraction))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .b_global()
        .write_async(|x| x.set_value(s.gain_1))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .b_ggh()
        .write_async(|x| x.set_value(s.gain_2))
        .await?;
    paj.ll
        .control()
        .bank_0()
        .cmd_max_object_num()
        .write_async(|x| x.set_value(s.max_object_cnt))
        .await?;
    paj.ll
        .control()
        .bank_0()
        .cmd_nthd()
        .write_async(|x| x.set_value(s.noise_threshold))
        .await?;
    paj.ll
        .control()
        .bank_0()
        .cmd_dsp_operation_mode()
        .write_async(|x| x.set_value(s.operation_mode))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .cmd_scale_resolution_x()
        .write_async(|x| x.set_value(s.resolution_x))
        .await?;
    paj.ll
        .control()
        .bank_c()
        .cmd_scale_resolution_y()
        .write_async(|x| x.set_value(s.resolution_y))
        .await?;
    paj.ll
        .control()
        .bank_0()
        .bank_0_sync_updated_flag()
        .write_async(|x| x.set_value(1))
        .await?;
    paj.ll
        .control()
        .bank_1()
        .bank_1_sync_updated_flag()
        .write_async(|x| x.set_value(1))
        .await?;
    Ok(())
}

async fn paj_read_settings(
    paj: &mut Paj<'_>,
) -> Result<PajSettings, Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>> {
    Ok(PajSettings {
        area_threshold_max: paj
            .ll
            .control()
            .bank_0()
            .cmd_oahb()
            .read_async()
            .await?
            .value(),
        area_threshold_min: paj
            .ll
            .control()
            .bank_c()
            .cmd_oalb()
            .read_async()
            .await?
            .value(),
        brightness_threshold: paj
            .ll
            .control()
            .bank_c()
            .cmd_thd()
            .read_async()
            .await?
            .value(),
        exposure_time: paj
            .ll
            .control()
            .bank_1()
            .b_expo_r()
            .read_async()
            .await?
            .value(),
        frame_period: paj
            .ll
            .control()
            .bank_c()
            .cmd_frame_period()
            .read_async()
            .await?
            .value(),
        frame_subtraction: paj
            .ll
            .control()
            .bank_0()
            .cmd_frame_subtraction_on()
            .read_async()
            .await?
            .value(),
        gain_1: paj
            .ll
            .control()
            .bank_1()
            .b_global_r()
            .read_async()
            .await?
            .value(),
        gain_2: paj
            .ll
            .control()
            .bank_1()
            .b_ggh_r()
            .read_async()
            .await?
            .value(),
        max_object_cnt: paj
            .ll
            .control()
            .bank_0()
            .cmd_max_object_num()
            .read_async()
            .await?
            .value(),
        noise_threshold: paj
            .ll
            .control()
            .bank_0()
            .cmd_nthd()
            .read_async()
            .await?
            .value(),
        operation_mode: paj
            .ll
            .control()
            .bank_0()
            .cmd_dsp_operation_mode()
            .read_async()
            .await?
            .value(),
        resolution_x: paj
            .ll
            .control()
            .bank_c()
            .cmd_scale_resolution_x()
            .read_async()
            .await?
            .value(),
        resolution_y: paj
            .ll
            .control()
            .bank_c()
            .cmd_scale_resolution_y()
            .read_async()
            .await?
            .value(),
    })
}

impl PajsSettings {
    /// Since: Odyssey Desktop 0.7.0.
    pub async fn apply(
        &self,
        pajr2: &mut Paj<'_>,
        pajr3: &mut Paj<'_>,
    ) -> Result<(), Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>> {
        paj_apply_settings(pajr2, &self.0).await?;
        paj_apply_settings(pajr3, &self.1).await
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub async fn read_from_pajs(
        pajr2: &mut Paj<'_>,
        pajr3: &mut Paj<'_>,
    ) -> Result<Self, Paj7025Error<DeviceError<embassy_nrf::spim::Error, Infallible>>> {
        Ok(Self(
            paj_read_settings(pajr2).await?,
            paj_read_settings(pajr3).await?,
        ))
    }
}

mod heapless_str32_cbor {
    use cfg_noodle::minicbor::decode::Error;
    use cfg_noodle::minicbor::encode::{Error as EncodeError, Write};
    use cfg_noodle::minicbor::{Decoder, Encoder};

    /// Since: Odyssey Desktop 0.7.0.
    pub(super) fn encode<Ctx, W: Write>(
        s: &heapless::String<32>,
        e: &mut Encoder<W>,
        _ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.str(s.as_str())?;
        Ok(())
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub(super) fn decode<'b, Ctx>(
        d: &mut Decoder<'b>,
        _ctx: &mut Ctx,
    ) -> Result<heapless::String<32>, Error> {
        let s = d.str()?;
        let mut hs: heapless::String<32> = heapless::String::new();
        for c in s.chars() {
            if hs.push(c).is_err() {
                break;
            }
        }
        Ok(hs)
    }

    /// Since: Odyssey Desktop 0.7.0.
    pub(super) fn cbor_len<Ctx>(s: &heapless::String<32>, _ctx: &mut Ctx) -> usize {
        let n = s.as_bytes().len();
        let header = if n <= 23 { 1 } else { 2 };
        header + n
    }
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct GeneralSettings {
    /// Since: Odyssey Desktop 0.7.0.
    #[n(0)]
    pub impact_threshold: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(1)]
    pub suppress_ms: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(2)]
    pub accel_config: odyssey_protocol::AccelConfig,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(3)]
    pub gyro_config: odyssey_protocol::GyroConfig,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(4)]
    pub camera_model_nf: CameraCalibrationParams,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(5)]
    pub camera_model_wf: CameraCalibrationParams,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(6)]
    pub stereo_iso: StereoCalibrationParams,
    /// Ignored: the device picks USB or BLE from the USB state at run time. The field stays so
    /// settings stored by earlier firmware keep decoding with the same CBOR indices.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    #[n(7)]
    pub transport_mode: odyssey_protocol::control::device::TransportMode,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(8)]
    #[cbor(with = "heapless_str32_cbor")]
    pub name: heapless::String<32>,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            // 25 m/s^2 (about 2.5 g).
            impact_threshold: 25,
            suppress_ms: 100,
            accel_config: Default::default(),
            gyro_config: Default::default(),
            camera_model_nf: CameraCalibrationParams {
                camera_matrix: [5896.181, 0.0, 2047.5, 0.0, 5896.181, 2047.5, 0.0, 0.0, 1.0],
                dist_coeffs: [0.0, 0.0, 0.0, 0.0, 0.0],
            },
            camera_model_wf: CameraCalibrationParams {
                camera_matrix: [
                    1434.9723, 0.0, 2036.575, 0.0, 1437.214, 2088.8027, 0.0, 0.0, 1.0,
                ],
                dist_coeffs: [
                    0.039820533,
                    -0.03993317,
                    0.00043006078,
                    -0.0012057066,
                    0.005302235,
                ],
            },
            stereo_iso: Default::default(),
            transport_mode: odyssey_protocol::control::device::TransportMode::Ble,
            name: heapless::String::new(),
        }
    }
}

impl GeneralSettings {
    /// Since: Odyssey Desktop 0.7.0.
    pub fn set_general_config(&mut self, config: &odyssey_protocol::wire::GeneralConfig) {
        use odyssey_protocol::wire::GeneralConfig as GC;
        match config {
            GC::ImpactThreshold(v) => self.impact_threshold = *v,
            GC::SuppressMs(v) => self.suppress_ms = *v,
            GC::AccelConfig(v) => {
                self.accel_config = v.clone().into();
                ACCEL_ODR.store(v.accel_odr, Ordering::Relaxed);
            }
            GC::GyroConfig(v) => self.gyro_config = v.clone(),
            GC::CameraModelNf(v) => self.camera_model_nf = v.clone(),
            GC::CameraModelWf(v) => self.camera_model_wf = v.clone(),
            GC::StereoIso(v) => self.stereo_iso = v.clone(),
        }
    }
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct TransientSettings {
    /// Since: Odyssey Desktop 0.7.0.
    #[n(0)]
    pub mode: odyssey_protocol::legacy::Mode,
}

impl Default for TransientSettings {
    fn default() -> Self {
        Self {
            mode: odyssey_protocol::legacy::Mode::Object,
        }
    }
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct BleBondSettings {
    /// Since: Odyssey Desktop 0.7.0.
    #[n(0)]
    pub bd_addr: [u8; 6],
    /// Since: Odyssey Desktop 0.7.0.
    #[n(1)]
    pub ltk: [u8; 16],
    /// Since: Odyssey Desktop 0.7.0.
    #[n(2)]
    pub security_level: u8,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(3)]
    pub is_bonded: bool,
    /// Since: Odyssey Desktop 0.7.0.
    #[n(4)]
    pub irk: Option<[u8; 16]>,
    /// Since: Unreleased.
    #[n(5)]
    pub addr_kind: Option<u8>,
}

impl Default for BleBondSettings {
    fn default() -> Self {
        Self {
            bd_addr: [0; 6],
            ltk: [0; 16],
            security_level: 0,
            is_bonded: false,
            irk: None,
            addr_kind: None,
        }
    }
}

impl BleBondSettings {
    /// Since: Odyssey Desktop 0.7.0.
    pub fn from_bond_info(info: &trouble_host::prelude::BondInformation) -> Self {
        let mut bd_addr = [0u8; 6];
        bd_addr.copy_from_slice(info.identity.addr.addr.raw());
        Self {
            bd_addr,
            ltk: info.ltk.to_le_bytes(),
            security_level: match info.security_level {
                trouble_host::prelude::SecurityLevel::NoEncryption => 0,
                trouble_host::prelude::SecurityLevel::Encrypted => 1,
                trouble_host::prelude::SecurityLevel::EncryptedAuthenticated => 2,
            },
            is_bonded: info.is_bonded,
            irk: info.identity.irk.map(|irk| irk.to_le_bytes()),
            addr_kind: Some(info.identity.addr.kind.as_raw()),
        }
    }

    /// Since: Unreleased.
    pub fn to_bond_infos(
        &self,
    ) -> impl Iterator<Item = trouble_host::prelude::BondInformation> + '_ {
        let stored_irk = self
            .irk
            .and_then(trouble_host::prelude::IdentityResolvingKey::from_le_bytes);
        let invalid_irk = self.irk.is_some() && stored_irk.is_none();
        let address_kinds = match (self.is_bonded, invalid_irk, self.addr_kind) {
            (false, _, _) | (true, true, _) => [(None, false), (None, false)],
            (true, false, Some(kind)) => [(Some(kind), true), (None, false)],
            (true, false, None) => [
                (
                    Some(trouble_host::prelude::AddrKind::PUBLIC.as_raw()),
                    false,
                ),
                (Some(trouble_host::prelude::AddrKind::RANDOM.as_raw()), true),
            ],
        };
        address_kinds
            .into_iter()
            .filter_map(move |(kind, include_irk)| {
                let kind = kind?;
                Some(trouble_host::prelude::BondInformation {
                    identity: trouble_host::prelude::Identity {
                        addr: trouble_host::prelude::Address::new(
                            trouble_host::prelude::AddrKind::new(kind),
                            trouble_host::prelude::BdAddr::new(self.bd_addr),
                        ),
                        irk: if include_irk { stored_irk } else { None },
                    },
                    security_level: match self.security_level {
                        0 => trouble_host::prelude::SecurityLevel::NoEncryption,
                        1 => trouble_host::prelude::SecurityLevel::Encrypted,
                        2 => trouble_host::prelude::SecurityLevel::EncryptedAuthenticated,
                        _ => trouble_host::prelude::SecurityLevel::NoEncryption,
                    },
                    is_bonded: self.is_bonded,
                    ltk: trouble_host::prelude::LongTermKey::from_le_bytes(self.ltk),
                })
            })
    }
}
