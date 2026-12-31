//! Flash-backed settings for atslite boards, stored with cfg-noodle: the BLE bond, general
//! device settings and PAG sensor settings.

use core::cell::RefCell;

use cfg_noodle::flash::Flash;
use cfg_noodle::minicbor::{CborLen, Decode, Encode};
use cfg_noodle::sequential_storage::cache::Cache;
use cfg_noodle::{StorageListNode, minicbor};
use defmt::Format;
use donger_common::settings_worker::{self, SettingsStore, settings_region, text_cbor};
use embassy_executor::Spawner;
use embassy_futures::join::join4;
use embassy_nrf::nvmc::Nvmc;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_time::{Duration, Timer};
use odyssey_cv::exposure::{Limits, Setting};
use odyssey_cv::shots::Mode;
use odyssey_protocol::defaults::{self, pag7665};
use odyssey_protocol::pag7665::{
    AREA_MAX_REGISTERS, AREA_MIN_REGISTERS, EXPOSURE_REGISTER, Exposure, FRAME_RATE_REGISTER,
    GAIN_REGISTER, LIGHT_THRESHOLD_REGISTER,
};
use odyssey_protocol::v1::{Error, ShotDetectionMode, ShotDetectionModes};
use pag7665qn::regs;

mod bonds;

pub use bonds::{BleBondSettings, BondsFull};
use bonds::{BleBonds, ble_bond_default, ble_bond_from_bond_info};

pub static STORE: SettingsStore = SettingsStore::new();

// Firmware before multi-bond support kept one bond here. Read once to migrate it.
static NODE_BLE_BOND: StorageListNode<BleBondSettings> = StorageListNode::new("settings/ble_bond");
static NODE_BLE_BONDS: StorageListNode<BleBonds> = StorageListNode::new("settings/ble_bonds");
static NODE_GENERAL: StorageListNode<GeneralSettings> = StorageListNode::new("settings/general");
static NODE_PAG: StorageListNode<PagSettings> = StorageListNode::new("settings/pag");

// Access is synchronous on the single-threaded application executor: a settings borrow never
// survives an await and cannot alias the object-mode, USB-control or BLE handlers.
static SETTINGS: Mutex<ThreadModeRawMutex, RefCell<Option<Settings>>> =
    Mutex::new(RefCell::new(None));

pub fn publish(settings: Settings) {
    SETTINGS.lock(|cell| {
        let mut slot = cell.borrow_mut();
        assert!(slot.is_none(), "settings already initialized");
        *slot = Some(settings);
    });
}

/// Borrows the settings.
///
/// # Panics
///
/// Panics before [`publish`]. A board publishes them before it starts a task that uses them.
pub fn with_settings<R>(f: impl FnOnce(&mut Settings) -> R) -> R {
    SETTINGS.lock(|cell| {
        let mut slot = cell.borrow_mut();
        f(slot.as_mut().expect("settings not initialized"))
    })
}

#[embassy_executor::task]
async fn worker_task(
    flash_dev: embassy_embedded_hal::adapter::BlockingAsync<Nvmc<'static>>,
    region: core::ops::Range<u32>,
) {
    let mut flash = Flash::new(flash_dev, region, Cache::new_uncached());
    settings_worker::run(&STORE, &mut flash, |error| {
        if matches!(error, cfg_noodle::error::LoadStoreError::FlashRead(_)) {
            crate::startup_diagnostics::Phase::SettingsUnreadable.publish();
        } else {
            crate::startup_diagnostics::Phase::SettingsInconsistent.publish();
        }
    })
    .await
}

/// Resets the chip once the settings are in flash. `delay` gives a last answer time to go out.
///
/// A host may reset straight after it changes a setting, and the worker writes in the background.
pub(crate) async fn store_and_reset(delay: Duration) -> ! {
    Timer::after(delay).await;
    STORE.wait_settled().await;
    cortex_m::peripheral::SCB::sys_reset();
}

/// Spawns the settings I/O worker. Call before `init_nodes()` or any `attach_with_default` on
/// `STORE`. Attaches no nodes. Call `publish` after loading the board's nodes.
pub async fn init_core(
    spawner: &Spawner,
    flash_dev: embassy_embedded_hal::adapter::BlockingAsync<Nvmc<'static>>,
) {
    spawner.spawn(worker_task(flash_dev, settings_region()).unwrap());
}

/// Loads every node of this crate, moving a bond stored by single-bond firmware into the first
/// slot. Call after `init_core()`. Await it together with any board-specific node loading, for
/// example with `join`, so one flash read serves all of them, then `publish` the result.
///
/// `general` is what a tracker without saved settings starts with. It has the board's cameras.
pub async fn init_nodes(general: fn() -> GeneralSettings) -> Settings {
    let (h_legacy, h_bonds, h_general, h_pag) = join4(
        NODE_BLE_BOND.attach_with_default(&STORE.list, ble_bond_default),
        NODE_BLE_BONDS.attach_with_default(&STORE.list, BleBonds::default),
        NODE_GENERAL.attach_with_default(&STORE.list, general),
        NODE_PAG.attach_with_default(&STORE.list, PagSettings::default),
    )
    .await;
    let (mut h_legacy, mut h_bonds) = (h_legacy.unwrap(), h_bonds.unwrap());

    let mut bonds = h_bonds.load();
    let legacy = h_legacy.load();
    if legacy.is_bonded {
        if bonds.is_empty() && bonds.store(legacy, None).is_ok() {
            h_bonds.write(&bonds).await.unwrap();
        }
        h_legacy.write(&ble_bond_default()).await.unwrap();
        STORE.flush_now();
    }

    Settings {
        ble_bonds: bonds,
        general: h_general.unwrap().load(),
        pag: h_pag.unwrap().load().with_defaults_for_zero(),
    }
}

#[derive(Debug)]
pub struct Settings {
    ble_bonds: BleBonds,
    pub general: GeneralSettings,
    pub pag: PagSettings,
}

impl Settings {
    /// The stored bonds, ready to load into the BLE host.
    pub fn bond_infos(&self) -> impl Iterator<Item = trouble_host::prelude::BondInformation> + '_ {
        self.ble_bonds.infos()
    }

    /// Whether every slot holds a bond.
    pub fn bonds_full(&self) -> bool {
        self.ble_bonds.is_full()
    }

    /// Stores `entry`, replacing a bond with the same identity or filling a free slot, and
    /// writes the bonds to flash.
    ///
    /// # Errors
    ///
    /// Returns [`BondsFull`] when `entry` is a new host and every slot is in use. Nothing changes.
    pub fn bond_store(&mut self, entry: BleBondSettings) -> Result<(), BondsFull> {
        self.bond_store_with_kind(entry, None)
    }

    /// Stores a bond learned from an authenticated BLE connection.
    pub fn bond_store_info(
        &mut self,
        info: &trouble_host::prelude::BondInformation,
    ) -> Result<(), BondsFull> {
        self.bond_store_with_kind(
            ble_bond_from_bond_info(info),
            Some(info.identity.addr.kind.as_raw()),
        )
    }
    /// Records the address kind only after Trouble confirms the stored bond key.
    pub fn learn_bond_address(&mut self, info: &trouble_host::prelude::BondInformation) -> bool {
        if !self.ble_bonds.learn_address(info) {
            return false;
        }
        self.ble_bonds_write();
        true
    }

    fn bond_store_with_kind(
        &mut self,
        entry: BleBondSettings,
        address_kind: Option<u8>,
    ) -> Result<(), BondsFull> {
        self.ble_bonds.store(entry, address_kind)?;
        self.ble_bonds_write();
        Ok(())
    }

    /// Removes the bond whose identity address is `bd_addr` and writes the bonds to flash.
    /// Returns whether one was found.
    pub fn bond_remove(&mut self, bd_addr: [u8; 6]) -> bool {
        if !self.ble_bonds.remove(bd_addr) {
            return false;
        }
        self.ble_bonds_write();
        true
    }

    /// Removes every bond and writes the empty slots to flash.
    pub fn bonds_clear(&mut self) {
        self.ble_bonds = BleBonds::default();
        self.ble_bonds_write();
    }

    fn ble_bonds_write(&self) {
        embassy_futures::block_on(async {
            let mut hb = NODE_BLE_BONDS.attach(&STORE.list).await.unwrap();
            hb.write(&self.ble_bonds).await.unwrap();
        });
        STORE.flush_now();
    }

    pub fn general_write(&self) {
        embassy_futures::block_on(async {
            let mut hg = NODE_GENERAL.attach(&STORE.list).await.unwrap();
            hg.write(&self.general).await.unwrap();
        });
        STORE.flush_now();
    }

    pub fn pag_write(&self) {
        embassy_futures::block_on(async {
            let mut hp = NODE_PAG.attach(&STORE.list).await.unwrap();
            hp.write(&self.pag).await.unwrap();
        });
        STORE.flush_now();
    }
}

#[derive(Debug, Clone, Encode, Decode, CborLen, Format)]
pub struct GeneralSettings {
    /// Ignored: the device picks USB or BLE from the USB state at run time. The field stays so
    /// settings stored by earlier firmware keep decoding with the same CBOR indices.
    #[n(0)]
    pub transport_mode: odyssey_protocol::control::device::TransportMode,
    #[n(1)]
    pub impact_threshold: u8,
    #[n(2)]
    pub suppress_ms: u8,
    #[n(3)]
    pub accel_config: odyssey_protocol::AccelConfig,
    #[n(4)]
    pub gyro_config: odyssey_protocol::GyroConfig,
    #[n(5)]
    pub camera_model_nf: odyssey_protocol::wire::CameraCalibrationParams,
    #[n(6)]
    pub camera_model_wf: odyssey_protocol::wire::CameraCalibrationParams,
    #[n(7)]
    pub stereo_iso: odyssey_protocol::wire::StereoCalibrationParams,
    #[n(8)]
    #[cbor(with = "text_cbor")]
    pub name: heapless::String<32>,
    // CBOR index 9 held the IMU report rate in settings saved by nightly firmware of December
    // 2026. Decoding skips it, and a new field must not use it.
    /// The code of the [`ShotDetectionMode`]. Settings that earlier firmware saved have none.
    #[n(10)]
    pub shot_detection_mode: Option<u16>,
}

impl Default for GeneralSettings {
    /// The settings of a tracker with a PAG7665QN.
    fn default() -> Self {
        Self {
            transport_mode: odyssey_protocol::control::device::TransportMode::Ble,
            impact_threshold: defaults::IMPACT_THRESHOLD,
            suppress_ms: defaults::SUPPRESS_MS,
            accel_config: Default::default(),
            gyro_config: Default::default(),
            camera_model_nf: defaults::PAG7665_CAMERA,
            camera_model_wf: defaults::NO_CAMERA,
            stereo_iso: odyssey_protocol::wire::StereoCalibrationParams {
                r: [0.0; 9],
                t: [0.0; 3],
            },
            name: heapless::String::new(),
            shot_detection_mode: None,
        }
    }
}

impl GeneralSettings {
    /// The settings of a tracker with two PAJ7025 cameras.
    #[must_use]
    pub fn two_cameras() -> Self {
        Self {
            camera_model_nf: defaults::LEGACY_NF_CAMERA,
            camera_model_wf: defaults::LEGACY_WF_CAMERA,
            stereo_iso: Default::default(),
            ..Default::default()
        }
    }

    /// Replaces the cameras of a tracker with two of them if they are those of a tracker with a
    /// PAG7665QN. Earlier firmware used and saved those until the tracker was calibrated.
    #[must_use]
    pub fn with_two_cameras(mut self) -> Self {
        // `NO_CAMERA` comes back from the computer with a 1 in its last place, so only its focal
        // length tells it from a camera.
        if self.camera_model_wf.camera_matrix[0] != 0.0 {
            return self;
        }
        let default = Self::two_cameras();
        self.camera_model_wf = default.camera_model_wf;
        self.stereo_iso = default.stereo_iso;
        if self.camera_model_nf == defaults::PAG7665_CAMERA {
            self.camera_model_nf = default.camera_model_nf;
        }
        self
    }

    pub fn shot_detection_modes(&self) -> ShotDetectionModes {
        let available = [ShotDetectionMode::Threshold, ShotDetectionMode::Smart];
        ShotDetectionModes::from_saved(self.shot_detection_mode, available)
    }

    pub fn set_shot_detection_mode(&mut self, mode: ShotDetectionMode) -> Result<(), Error> {
        self.shot_detection_mode = Some(self.shot_detection_modes().code_for(mode)?);
        Ok(())
    }

    /// What counts as a shot.
    pub fn shot_mode(&self) -> Mode {
        if self.shot_detection_modes().selected == ShotDetectionMode::Smart {
            return Mode::Smart;
        }
        Mode::Threshold {
            accel: f32::from(self.impact_threshold),
            gap_us: u32::from(self.suppress_ms) * 1_000,
        }
    }

    pub fn set_general_config(&mut self, config: &odyssey_protocol::v1::ConfigValue) {
        use odyssey_protocol::v1::ConfigValue as CV;
        match *config {
            CV::ImpactThreshold(v) => self.impact_threshold = v,
            CV::SuppressMs(v) => self.suppress_ms = v,
            CV::Accel(v) => self.accel_config = v.into(),
            CV::Gyro(v) => self.gyro_config = v.into(),
            CV::CameraNf(v) => self.camera_model_nf = v.into(),
            CV::CameraWf(v) => self.camera_model_wf = v.into(),
            CV::StereoIso(v) => self.stereo_iso = v.into(),
        }
    }
}

/// What the user configured on the PAG7665QN, as register values. They are kept across power cycles
/// once they are saved.
///
/// This is the only place that knows them. The camera's own registers can differ while auto exposure
/// or an image session is on, so nothing is saved from there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, CborLen, Format)]
pub struct PagSettings {
    /// Exposure register (0x67): bits 6:0 are exposure time in 100 µs. Bit 7 is `LED_Always_ON`,
    /// which is on whatever is saved here.
    #[n(0)]
    pub exposure: u8,
    /// Analog gain register (0x68)
    #[n(1)]
    pub gain: u8,
    /// Light threshold register (0x6D)
    #[n(2)]
    pub light_threshold: u8,
    /// Area lower bound registers (0x6E-0x6F)
    #[n(3)]
    pub area_min: u16,
    /// Area upper bound registers (0x70-0x71)
    #[n(4)]
    pub area_max: u16,
    /// Circle R lower bound register (0x23)
    #[n(5)]
    pub circle_r_min: u8,
    /// Circle R upper bound register (0x24)
    #[n(6)]
    pub circle_r_max: u8,
    /// Circle K lower bound register (0x77)
    #[n(7)]
    pub circle_k_min: u8,
    /// Circle K upper bound register (0x78)
    #[n(8)]
    pub circle_k_max: u8,
    /// Frame rate register (0x13)
    #[n(9)]
    pub frame_rate: u8,
    #[n(10)]
    pub auto_exposure: Option<bool>,
}

impl Default for PagSettings {
    fn default() -> Self {
        Self {
            exposure: pag7665::EXPOSURE,
            gain: pag7665::GAIN,
            light_threshold: pag7665::LIGHT_THRESHOLD,
            area_min: pag7665::AREA_MIN,
            area_max: pag7665::AREA_MAX,
            circle_r_min: pag7665::CIRCLE_R_MIN,
            circle_r_max: pag7665::CIRCLE_R_MAX,
            circle_k_min: pag7665::CIRCLE_K_MIN,
            circle_k_max: pag7665::CIRCLE_K_MAX,
            frame_rate: pag7665::FRAME_RATE,
            auto_exposure: None,
        }
    }
}

impl PagSettings {
    /// Replaces fields whose register value of 0 disables the sensor or means something else
    /// than it says with their defaults: frame rate, gain, exposure time (the register's 0
    /// means 1000 µs) and the area upper bound. Flash that holds such a value, from any
    /// earlier write, then cannot stop tracking at boot.
    #[must_use]
    pub fn with_defaults_for_zero(mut self) -> Self {
        let default = Self::default();
        if self.frame_rate == 0 {
            self.frame_rate = default.frame_rate;
        }
        if self.gain == 0 {
            self.gain = default.gain;
        }
        if Exposure::from_register(self.exposure).steps() == 0 {
            self.exposure |= Exposure::from_register(default.exposure).steps();
        }
        if self.area_max == 0 {
            self.area_max = default.area_max;
        }
        self
    }

    /// Takes over what a host wrote to a register of bank 0. The others are not kept.
    pub(crate) fn set_register(&mut self, address: u8, data: u8) {
        let set_byte = |value: &mut u16, index: usize| {
            let mut bytes = value.to_le_bytes();
            bytes[index] = data;
            *value = u16::from_le_bytes(bytes);
        };
        let [area_min_lo, area_min_hi] = AREA_MIN_REGISTERS;
        let [area_max_lo, area_max_hi] = AREA_MAX_REGISTERS;
        match address {
            EXPOSURE_REGISTER => self.exposure = data,
            GAIN_REGISTER => self.gain = data,
            FRAME_RATE_REGISTER => self.frame_rate = data,
            LIGHT_THRESHOLD_REGISTER => self.light_threshold = data,
            regs::CIRCLE_R_LB => self.circle_r_min = data,
            regs::CIRCLE_R_UB => self.circle_r_max = data,
            regs::CIRCLE_K_LB => self.circle_k_min = data,
            regs::CIRCLE_K_UB => self.circle_k_max = data,
            _ if address == area_min_lo => set_byte(&mut self.area_min, 0),
            _ if address == area_min_hi => set_byte(&mut self.area_min, 1),
            _ if address == area_max_lo => set_byte(&mut self.area_max, 0),
            _ if address == area_max_hi => set_byte(&mut self.area_max, 1),
            _ => {}
        }
    }

    pub(crate) fn start(&self) -> Setting {
        Setting {
            exposure: Exposure::from_register(self.exposure).steps(),
            gain: self.gain,
        }
    }

    /// What the adaptive controller has to respect.
    pub(crate) fn limits(&self) -> Limits {
        Limits::new(
            self.start(),
            self.frame_rate,
            self.area_min,
            self.area_max,
            self.light_threshold,
        )
    }
}

#[cfg(test)]
mod tests {
    use cfg_noodle::minicbor;

    use super::*;

    #[test]
    fn a_name_is_stored_as_plain_text() {
        for length in [0, 23, 24, 32] {
            let name = &"abcdefghijklmnopqrstuvwxyz012345"[..length];
            let general = GeneralSettings {
                name: name.try_into().unwrap(),
                ..GeneralSettings::default()
            };
            let mut stored = [0; 512];
            let mut encoder = minicbor::Encoder::new(&mut stored[..]);
            encoder.encode(&general).unwrap();
            let used = 512 - encoder.into_writer().len();
            // cfg-noodle asks for the length before it writes.
            assert_eq!(minicbor::len(&general), used);
            // The name is the last field.
            let mut text = minicbor::Decoder::new(&stored[..used]);
            text.set_position(used - length - if length < 24 { 1 } else { 2 });
            assert_eq!(text.str().unwrap(), name);
            let loaded: GeneralSettings = minicbor::decode(&stored[..used]).unwrap();
            assert_eq!(loaded.name, name);
        }
    }

    #[test]
    fn zero_pag_values_fall_back_to_defaults_and_valid_ones_stay() {
        let default = super::PagSettings::default();
        let zeroed = super::PagSettings {
            frame_rate: 0,
            gain: 0,
            exposure: 0x80,
            area_max: 0,
            ..default.clone()
        }
        .with_defaults_for_zero();
        assert_eq!(zeroed.frame_rate, default.frame_rate);
        assert_eq!(zeroed.gain, default.gain);
        assert_eq!(zeroed.exposure, default.exposure);
        assert_eq!(zeroed.area_max, default.area_max);
        let kept = super::PagSettings {
            frame_rate: 90,
            gain: 2,
            exposure: 0x05,
            area_max: 40,
            ..default
        };
        let after = kept.with_defaults_for_zero();
        assert_eq!(
            (after.frame_rate, after.gain, after.exposure, after.area_max),
            (90, 2, 0x05, 40)
        );
    }

    #[test]
    fn each_kept_register_changes_the_setting_that_is_saved() {
        let mut settings = PagSettings::default();
        for (address, data) in [
            (EXPOSURE_REGISTER, 1),
            (GAIN_REGISTER, 2),
            (LIGHT_THRESHOLD_REGISTER, 3),
            (AREA_MIN_REGISTERS[0], 4),
            (AREA_MIN_REGISTERS[1], 5),
            (AREA_MAX_REGISTERS[0], 6),
            (AREA_MAX_REGISTERS[1], 7),
            (regs::CIRCLE_R_LB, 8),
            (regs::CIRCLE_R_UB, 9),
            (regs::CIRCLE_K_LB, 10),
            (regs::CIRCLE_K_UB, 11),
            (FRAME_RATE_REGISTER, 12),
        ] {
            settings.set_register(address, data);
        }
        let expected = PagSettings {
            exposure: 1,
            gain: 2,
            light_threshold: 3,
            area_min: 0x0504,
            area_max: 0x0706,
            circle_r_min: 8,
            circle_r_max: 9,
            circle_k_min: 10,
            circle_k_max: 11,
            frame_rate: 12,
            auto_exposure: None,
        };
        assert_eq!(settings, expected);

        settings.set_register(regs::SENSOR_SIZE_SEL, 13);
        assert_eq!(settings, expected);
    }
}
