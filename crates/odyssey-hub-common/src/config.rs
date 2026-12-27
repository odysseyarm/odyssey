//! Settings files in the user config directory: per-tracker shot delays and zeros, screen
//! calibrations, the accessory map, and Desktop UI state.
//!
//! Loaders fall back to defaults when a file is missing or corrupt, and report a corrupt file
//! instead of failing. Writers replace their files through a staged temporary file, so a failed
//! write leaves the old contents in place. Saving for one tracker changes only its entry, and
//! never replaces a file that can't be read.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use app_dirs2::{AppDataType, AppInfo, get_app_root};
use odyssey_common::ScreenCalibration;
use tokio::fs;

use crate::accessory::AccessoryInfo;
use crate::hexkeymap::HexKeyMapN;

mod screen_groups;

/// Why the hub refuses to write the exposure, gain or frame rate of a tracker that uses the
/// exposure of its screens. Desktop looks for this text to explain what to do.
pub const SHARED_EXPOSURE_REFUSED: &str = "This tracker uses the shared exposure. Change it on Screens, or give the tracker a custom one.";

pub use screen_groups::{
    Arrangement, CalibratedScreens, ScreenGroup, ScreenGroupError, ScreenGroups, ScreenPower,
    TrackerGroups, screens_label,
};

pub const APP_INFO: AppInfo = AppInfo {
    name: "odyssey",
    author: "odysseyarm",
};

/// Why a settings file could not be located, written or encoded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("the user config directory is unavailable")]
    ConfigDir(#[from] app_dirs2::AppDirsError),
    #[error("reading or writing a settings file failed")]
    Io(#[from] std::io::Error),
    #[error("encoding the settings failed")]
    Json5(#[from] json5::Error),
    /// The UI-state writer thread panicked, so the edit may not have been saved.
    #[error("the settings writer stopped")]
    Writer(#[from] tokio::task::JoinError),
    #[cfg(feature = "sim")]
    #[error("the simulation config directory was already initialized")]
    SimulationRootAlreadySet,
}

#[cfg(feature = "sim")]
static SIMULATION_CONFIG_ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Selects an isolated config directory before simulated hub and UI tasks start.
///
/// # Errors
/// Returns an error if the directory cannot be created or a different root was already set.
#[cfg(feature = "sim")]
pub fn set_simulation_config_root(path: PathBuf) -> Result<(), ConfigError> {
    std::fs::create_dir_all(&path)?;
    if SIMULATION_CONFIG_ROOT
        .get()
        .is_some_and(|root| *root == path)
    {
        return Ok(());
    }
    SIMULATION_CONFIG_ROOT
        .set(path)
        .map_err(|_already_set| ConfigError::SimulationRootAlreadySet)
}

fn config_root() -> Result<PathBuf, ConfigError> {
    #[cfg(feature = "sim")]
    if let Some(root) = SIMULATION_CONFIG_ROOT.get() {
        return Ok(root.clone());
    }
    Ok(get_app_root(AppDataType::UserConfig, &APP_INFO)?)
}

#[derive(Clone, Debug)]
pub struct ConfigCorruptionEvent {
    pub file_type: ConfigFileType,
    pub file_path: String,
    pub error_message: String,
    pub using_default: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum ConfigFileType {
    DeviceShotDelays,
    DeviceOffsets,
    ScreenCalibration,
    AccessoryMap,
    /// Desktop's own choices, such as which display a calibration belongs to.
    UiState,
}

#[derive(Debug, Clone)]
pub enum ConfigLoadResult<T> {
    Success(T),
    CorruptedUsingDefault { path: PathBuf, error: String },
    NotFoundUsingDefault,
}

impl<T> ConfigLoadResult<T> {
    pub fn into_value(self) -> T
    where
        T: Default,
    {
        match self {
            Self::Success(val) => val,
            Self::CorruptedUsingDefault { .. } | Self::NotFoundUsingDefault => T::default(),
        }
    }

    pub fn is_corrupted(&self) -> bool {
        matches!(self, Self::CorruptedUsingDefault { .. })
    }

    pub fn corruption_info(&self) -> Option<(PathBuf, String)> {
        match self {
            Self::CorruptedUsingDefault { path, error } => Some((path.clone(), error.clone())),
            _ => None,
        }
    }
}

/// Identifies a monitor across launches.
///
/// Models repeat across a desk (two identical panels share a name), so the key
/// also carries the monitor's position in the virtual desktop. Rearranging the
/// monitors changes the key on purpose, because a remembered pick could now
/// point at a different screen.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct MonitorKey {
    pub name: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Desktop app state that is not a setting but should survive a restart.
///
/// Every field defaults when absent, so a file written before a field existed
/// still loads.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UiState {
    /// The monitor the user last picked in the screen picker.
    pub selected_monitor: Option<MonitorKey>,
    /// The screen (`screen_<id>.json`) the calibration wizard last saved for
    /// each monitor, so the next calibration of that monitor starts on the
    /// same screen number.
    pub calibration_screens: Vec<MonitorScreen>,
    /// What kind of display the calibration wizard last calibrated on each
    /// monitor, so a projector is not asked about again as a TV.
    pub display_kinds: Vec<MonitorDisplayKind>,
    /// Size a flat screen by the depth camera instead of by what the display
    /// reports about itself. Off by default: a display's own size is a better
    /// scale anchor when it is right. Applies to every monitor, and a size the
    /// user types still wins over both.
    pub prefer_camera_size: bool,
    /// Firmware updates that have started and not yet been seen to finish, one per unit.
    pub firmware_updates: Vec<FirmwareUpdateRecord>,
    /// Application versions that failed to start on a unit after an update.
    pub failed_firmware: Vec<FailedFirmware>,
    /// Overrides the default motion setting. `None` leaves the app's preference unchanged.
    pub reduce_motion: Option<bool>,
    /// The user has seen that closing the window leaves Odyssey running in the tray.
    pub tray_notice_seen: bool,
    /// The screen last chosen on the Games page for each game, by game id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub game_screens: BTreeMap<String, u8>,
    /// Which screens go together and where each tracker is. The hub is the only writer.
    #[serde(
        rename = "named_screen_groups",
        default = "ScreenGroups::from_older_file"
    )]
    pub screen_groups: ScreenGroups,
    /// Choices from before groups had names. Reading the file moves them to `screen_groups`.
    #[serde(rename = "screen_groups", skip_serializing_if = "Vec::is_empty")]
    power_groups: Vec<screen_groups::PowerGroups>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScreenExposurePreset {
    pub exposure_us: u16,
    pub gain: u8,
}

/// Where a tracker takes its exposure and gain from. Every mode keeps the active group, so the
/// tracked screens do not change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExposureMode {
    /// The active group's saved exposure and gain.
    #[default]
    Group,
    /// The firmware's auto exposure.
    Auto,
    /// The tracker's own exposure and gain, whichever group it follows.
    Fixed,
}

/// What a display is, as far as calibration cares: a flat panel has a known
/// physical size, a projected picture does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DisplayKind {
    /// A TV or monitor.
    #[default]
    Flat,
    /// A projector, or any projected image.
    Projector,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MonitorDisplayKind {
    pub monitor: MonitorKey,
    pub kind: DisplayKind,
}

/// A monitor and the screen (`screen_<id>.json`) calibrated for it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MonitorScreen {
    pub monitor: MonitorKey,
    pub screen_id: u8,
    /// The operating system's name for the display, which tells apart monitors that share an
    /// identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// What stays with the monitor, which lets the link follow it to another port, place, or
    /// resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
    /// The Windows device path, which tells apart monitors that share an identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_path: Option<String>,
}

impl MonitorScreen {
    /// Checks whether `self` links the display that `new` does, so that `new` replaces it.
    fn is_replaced_by(&self, new: &Self) -> bool {
        if new.display.is_none() && new.identity.is_none() {
            return self.monitor == new.monitor;
        }
        // Where the system names the monitor's port, that says more than the display's name.
        let same_port = match &new.device_path {
            Some(path) => self.device_path.as_ref() == Some(path),
            None => self.display == new.display,
        };
        let same_display = self.identity == new.identity && same_port;
        // Saved before displays were told apart, under this place alone.
        let from_this_place =
            self.identity.is_none() && self.display.is_none() && self.monitor == new.monitor;
        same_display || from_this_place
    }
}

/// An image a firmware update writes to a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateImage {
    Bootloader,
    NetCore,
    Application,
}

/// A firmware update that has started on a unit and not yet been seen to finish.
///
/// A unit that later appears in its bootloader with a matching record continues
/// the update without skipping the images already written.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FirmwareUpdateRecord {
    pub uuid: [u8; 6],
    /// The application version the update installs, as the firmware manifest names it.
    pub app_version: String,
    /// Images the update has finished writing, in the order they were written.
    pub written: Vec<UpdateImage>,
}

/// Why a firmware version that installed did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FirmwareFailure {
    /// The motion sensor did not start, so the unit rolled back or runs without it.
    MotionSensor,
}

/// An application version a unit failed to start, so Desktop stops offering it by itself.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FailedFirmware {
    pub uuid: [u8; 6],
    /// The application version that failed, as the firmware manifest names it.
    pub app_version: String,
    pub reason: FirmwareFailure,
}

impl UiState {
    /// Records `link`. A screen id holds one screen and a display one link, so an earlier link
    /// for the same screen id or display is dropped.
    pub fn remember_calibration_screen(&mut self, link: MonitorScreen) {
        self.calibration_screens
            .retain(|saved| saved.screen_id != link.screen_id && !saved.is_replaced_by(&link));
        self.calibration_screens.push(link);
    }

    /// Returns the kind of display last calibrated on `monitor`, if any.
    pub fn display_kind(&self, monitor: &MonitorKey) -> Option<DisplayKind> {
        self.display_kinds
            .iter()
            .find(|k| &k.monitor == monitor)
            .map(|k| k.kind)
    }

    pub fn remember_display_kind(&mut self, monitor: MonitorKey, kind: DisplayKind) {
        self.display_kinds.retain(|k| k.monitor != monitor);
        self.display_kinds
            .push(MonitorDisplayKind { monitor, kind });
    }

    /// Returns the unfinished firmware update recorded for the unit `uuid`, if any.
    pub fn firmware_update(&self, uuid: [u8; 6]) -> Option<&FirmwareUpdateRecord> {
        self.firmware_updates.iter().find(|r| r.uuid == uuid)
    }

    /// Records an unfinished update, replacing any earlier one for the same unit.
    pub fn remember_firmware_update(&mut self, record: FirmwareUpdateRecord) {
        self.firmware_updates.retain(|r| r.uuid != record.uuid);
        self.firmware_updates.push(record);
    }

    pub fn forget_firmware_update(&mut self, uuid: [u8; 6]) {
        self.firmware_updates.retain(|r| r.uuid != uuid);
    }

    /// Records that `failure.app_version` failed on its unit, replacing an earlier failure
    /// of that unit.
    pub fn remember_failed_firmware(&mut self, failure: FailedFirmware) {
        self.failed_firmware.retain(|f| f.uuid != failure.uuid);
        self.failed_firmware.push(failure);
    }

    pub fn forget_failed_firmware(&mut self, uuid: [u8; 6]) {
        self.failed_firmware.retain(|f| f.uuid != uuid);
    }
}

fn ui_state_path() -> Result<PathBuf, ConfigError> {
    Ok(config_root()?.join("ui_state.json"))
}

pub async fn ui_state_async() -> ConfigLoadResult<UiState> {
    match ui_state_path() {
        Ok(path) => load_ui_state_from(path).await,
        Err(e) => {
            tracing::error!("Failed to get UI state path: {}", e);
            ConfigLoadResult::NotFoundUsingDefault
        }
    }
}

/// Updates the latest on-disk UI state without replacing unrelated fields.
///
/// Writers are serialized through the atomic replacement, even if the awaiting
/// future is cancelled. A corrupt or unreadable existing file is never overwritten.
/// Callers that need user-intent ordering must enqueue edits before spawning work
/// and await them serially (a future is not scheduled until it is polled).
///
/// # Errors
/// Returns an error if resolving the state path, editing or writing the state fails,
/// or the blocking writer task panics.
pub async fn ui_state_update_async(
    edit: impl FnOnce(&mut UiState) + Send + 'static,
) -> Result<UiState, ConfigError> {
    let path = ui_state_path()?;
    Ok(tokio::task::spawn_blocking(move || update_ui_state_at(&path, edit)).await??)
}

static UI_STATE_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn update_ui_state_at(path: &Path, edit: impl FnOnce(&mut UiState)) -> std::io::Result<UiState> {
    // The worker, not its awaiting future, owns this guard: cancelling the caller
    // cannot let an older in-flight write land after a newer edit.
    let _guard = UI_STATE_WRITE_LOCK.lock().map_err(|error| {
        std::io::Error::other(format!("UI state writer lock poisoned: {error}"))
    })?;
    let mut state = match std::fs::read_to_string(path) {
        Ok(contents) => parse_ui_state(&contents).map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "Refusing to overwrite invalid UI state at {}: {error}",
                    path.display()
                ),
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => UiState::default(),
        Err(error) => return Err(error),
    };
    edit(&mut state);
    save_ui_state_to(path, &state)?;
    Ok(state)
}

async fn load_ui_state_from(path: PathBuf) -> ConfigLoadResult<UiState> {
    let contents = match fs::read_to_string(&path).await {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!("UI state file not found, using default values");
            return ConfigLoadResult::NotFoundUsingDefault;
        }
        Err(e) => {
            tracing::error!(
                "Failed to read UI state file at {}: {}. Using defaults.",
                path.display(),
                e
            );
            return ConfigLoadResult::CorruptedUsingDefault {
                path,
                error: e.to_string(),
            };
        }
    };

    match parse_ui_state(&contents) {
        Ok(state) => ConfigLoadResult::Success(state),
        Err(e) => {
            tracing::error!(
                "Corrupted UI state file at {}: {}. Using defaults.",
                path.display(),
                e
            );
            ConfigLoadResult::CorruptedUsingDefault {
                path,
                error: e.to_string(),
            }
        }
    }
}

fn parse_ui_state(contents: &str) -> Result<UiState, json5::Error> {
    let mut state: UiState = json5::from_str(contents)?;
    state
        .screen_groups
        .adopt(std::mem::take(&mut state.power_groups));
    state.screen_groups.adopt_tracker_choices();
    Ok(state)
}

fn save_ui_state_to(path: &Path, state: &UiState) -> std::io::Result<()> {
    stage_file(path, &serde_json::to_vec_pretty(state)?)?
        .persist(path)
        .map_err(|error| error.error)?;
    Ok(())
}

fn stage_file(path: &Path, contents: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(contents)?;
    temporary.as_file_mut().sync_all()?;
    Ok(temporary)
}

pub async fn device_shot_delays_async() -> ConfigLoadResult<HashMap<[u8; 6], u16>> {
    let config_dir = match config_root() {
        Ok(dir) => dir,
        Err(e) => {
            tracing::error!("Failed to get config directory: {}", e);
            return ConfigLoadResult::NotFoundUsingDefault;
        }
    };
    let path = config_dir.join("device_shot_delays.json");

    match fs::try_exists(&path).await {
        Ok(true) => {
            tracing::info!("Loading device delays from {}", path.display());
            match fs::read_to_string(&path).await {
                Ok(contents) => match json5::from_str::<HexKeyMapN<u16, 6>>(&contents) {
                    Ok(HexKeyMapN(map)) => ConfigLoadResult::Success(map),
                    Err(e) => {
                        tracing::error!(
                            "Corrupted device shot delays file at {}: {}. Using defaults.",
                            path.display(),
                            e
                        );
                        ConfigLoadResult::CorruptedUsingDefault {
                            path,
                            error: e.to_string(),
                        }
                    }
                },
                Err(e) => {
                    tracing::error!(
                        "Failed to read device shot delays file at {}: {}. Using defaults.",
                        path.display(),
                        e
                    );
                    ConfigLoadResult::CorruptedUsingDefault {
                        path,
                        error: e.to_string(),
                    }
                }
            }
        }
        Ok(false) => {
            tracing::warn!("Device shot delays file not found, using default values");
            ConfigLoadResult::NotFoundUsingDefault
        }
        Err(e) => {
            tracing::error!("Failed to check if device shot delays file exists: {}", e);
            ConfigLoadResult::NotFoundUsingDefault
        }
    }
}

/// Saves the shot delay of one tracker, in milliseconds, keeping the other saved delays.
///
/// # Errors
/// Returns an error if the config directory is unavailable, the saved delays can't be read, or
/// writing the file fails.
pub async fn device_shot_delay_save_async(uuid: [u8; 6], delay: u16) -> Result<(), ConfigError> {
    let path = config_root()?.join("device_shot_delays.json");
    tokio::task::spawn_blocking(move || save_tracker_entry(&path, uuid, Some(delay))).await??;
    Ok(())
}

/// Held while a file with an entry per tracker is read, changed and replaced. The blocking worker
/// holds it, so a cancelled caller can't let an older write land after a newer one.
static TRACKER_FILE_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_tracker_files() -> std::sync::MutexGuard<'static, ()> {
    // A panicked writer leaves the files whole, since they are only ever replaced.
    TRACKER_FILE_WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Sets or removes one tracker's entry in the file at `path`.
fn save_tracker_entry<T: serde::Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    uuid: [u8; 6],
    value: Option<T>,
) -> std::io::Result<()> {
    let _guard = lock_tracker_files();
    let (changed, _) = stage_tracker_entry(path, uuid, value)?;
    changed.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// The entries of a file that is about to be replaced, and its text if it exists.
///
/// A file that can't be read is an error, because replacing it would lose every entry.
fn saved_entries<T: serde::de::DeserializeOwned>(
    path: &Path,
) -> std::io::Result<(HexKeyMapN<T, 6>, Option<String>)> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((HexKeyMapN(HashMap::new()), None));
        }
        Err(error) => return Err(error),
    };
    let entries = json5::from_str(&contents).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "Refusing to overwrite invalid settings at {}: {error}",
                path.display()
            ),
        )
    })?;
    Ok((entries, Some(contents)))
}

/// Stages the file at `path` with one tracker's entry set or removed and the others as they were.
/// Also returns what the file holds now, `None` without a file. The caller holds the write lock.
fn stage_tracker_entry<T: serde::Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    uuid: [u8; 6],
    value: Option<T>,
) -> std::io::Result<(tempfile::NamedTempFile, Option<String>)> {
    let (mut entries, previous) = saved_entries::<T>(path)?;
    match value {
        Some(value) => entries.0.insert(uuid, value),
        None => entries.0.remove(&uuid),
    };
    let changed = json5::to_string(&entries).map_err(std::io::Error::other)?;
    Ok((stage_file(path, changed.as_bytes())?, previous))
}

/// Sight origin in tracker coordinates, in meters, when the mount has not been measured.
pub const DEFAULT_SIGHT_ORIGIN: nalgebra::Vector3<f32> = nalgebra::Vector3::new(0.0, -0.0635, 0.0);

pub async fn device_offsets_async() -> ConfigLoadResult<HashMap<[u8; 6], nalgebra::Isometry3<f32>>>
{
    let config_dir = match config_root() {
        Ok(dir) => dir,
        Err(e) => {
            tracing::error!("Failed to get config directory: {}", e);
            return ConfigLoadResult::NotFoundUsingDefault;
        }
    };
    let path = config_dir.join("device_offsets.json");

    match fs::try_exists(&path).await {
        Ok(true) => {
            tracing::info!("Loading device offsets from {}", path.display());
            match fs::read_to_string(&path).await {
                Ok(contents) => {
                    match json5::from_str::<HexKeyMapN<nalgebra::Isometry3<f32>, 6>>(&contents) {
                        Ok(HexKeyMapN(map)) => ConfigLoadResult::Success(map),
                        Err(e) => {
                            tracing::error!(
                                "Corrupted device offsets file at {}: {}. Using defaults.",
                                path.display(),
                                e
                            );
                            ConfigLoadResult::CorruptedUsingDefault {
                                path,
                                error: e.to_string(),
                            }
                        }
                    }
                }
                Err(e) => {
                    tracing::error!(
                        "Failed to read device offsets file at {}: {}. Using defaults.",
                        path.display(),
                        e
                    );
                    ConfigLoadResult::CorruptedUsingDefault {
                        path,
                        error: e.to_string(),
                    }
                }
            }
        }
        Ok(false) => {
            tracing::warn!("Device offsets file not found, using default values");
            ConfigLoadResult::NotFoundUsingDefault
        }
        Err(e) => {
            tracing::error!("Failed to check if device offsets file exists: {}", e);
            ConfigLoadResult::NotFoundUsingDefault
        }
    }
}

/// Saves the zero of one tracker, or removes its saved zero, keeping the zeros saved for others.
///
/// # Errors
/// Returns an error if the config directory is unavailable, the saved zeros can't be read, or
/// writing the file fails.
pub async fn device_offset_save_async(
    uuid: [u8; 6],
    zero: Option<nalgebra::Isometry3<f32>>,
) -> Result<(), ConfigError> {
    let path = config_root()?.join("device_offsets.json");
    tokio::task::spawn_blocking(move || save_tracker_entry(&path, uuid, zero)).await??;
    Ok(())
}

/// Saves a screen (when given) and one tracker's zero, leaving other saved zeros alone.
///
/// With no screen, only the zero is written. If replacing the screen fails, the writer rolls back
/// the offsets file.
///
/// # Errors
/// Returns an error if validation, encoding, or either file replacement fails.
pub async fn aim_calibration_save_async(
    uuid: [u8; 6],
    zero: Option<nalgebra::Isometry3<f32>>,
    screen_id: u8,
    screen: &ScreenCalibration<f32>,
) -> Result<(), ConfigError> {
    if screen_id > odyssey_common::MAX_SCREEN_ID {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "screen id is out of range",
        )
        .into());
    }
    screen.validate().map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
    })?;
    let screen = serde_json::to_vec(screen).map_err(std::io::Error::other)?;
    let config_dir = config_root()?;
    tokio::task::spawn_blocking(move || {
        replace_calibration_pair(
            &config_dir.join("device_offsets.json"),
            &config_dir.join("screens").join(screen_file_name(screen_id)),
            uuid,
            zero,
            &screen,
        )
    })
    .await??;
    Ok(())
}

fn replace_calibration_pair(
    offsets_path: &Path,
    screen_path: &Path,
    uuid: [u8; 6],
    zero: Option<nalgebra::Isometry3<f32>>,
    screen: &[u8],
) -> std::io::Result<()> {
    let Some(zero) = zero else {
        return stage_file(screen_path, screen)?
            .persist(screen_path)
            .map(|_| ())
            .map_err(|error| error.error);
    };
    let _guard = lock_tracker_files();
    let (new_offsets, old_offsets) = stage_tracker_entry(offsets_path, uuid, Some(zero))?;
    let new_screen = stage_file(screen_path, screen)?;
    new_offsets
        .persist(offsets_path)
        .map_err(|error| error.error)?;
    if let Err(error) = new_screen.persist(screen_path) {
        let rollback = match old_offsets {
            Some(contents) => stage_file(offsets_path, contents.as_bytes())
                .and_then(|file| file.persist(offsets_path).map(|_| ()).map_err(|e| e.error)),
            None => std::fs::remove_file(offsets_path),
        };
        return match rollback {
            Ok(()) => Err(error.error),
            Err(rollback_error) => Err(std::io::Error::other(format!(
                "screen replacement failed: {}; offset rollback failed: {rollback_error}",
                error.error
            ))),
        };
    }
    Ok(())
}

/// Returns the directory holding `screen_<id>.json`, one file per calibrated screen.
///
/// # Errors
/// Returns an error if the user config directory is unavailable.
pub fn screens_dir() -> Result<PathBuf, ConfigError> {
    Ok(config_root()?.join("screens"))
}

/// Returns the file name of the calibration for screen `id` inside [`screens_dir`].
pub fn screen_file_name(id: u8) -> String {
    format!("screen_{id}.json")
}

#[derive(Debug)]
pub struct ScreenCalibrationsResult {
    pub calibrations: arrayvec::ArrayVec<
        (u8, ScreenCalibration<f32>),
        { (odyssey_common::MAX_SCREEN_ID + 1) as usize },
    >,
    pub corrupted_screens: Vec<(u8, PathBuf, String)>,
}

/// Loads every `screen_<id>.json` in the user's screens directory.
pub async fn screen_calibrations_async() -> ScreenCalibrationsResult {
    match screens_dir() {
        Ok(dir) => screen_calibrations_from_dir_async(&dir).await,
        Err(e) => {
            tracing::error!("Failed to get config directory: {}", e);
            ScreenCalibrationsResult {
                calibrations: arrayvec::ArrayVec::new(),
                corrupted_screens: vec![],
            }
        }
    }
}

/// Loads every `screen_<id>.json` in `dir`, ordered by id.
///
/// Unreadable, malformed, or geometrically invalid calibrations are reported in
/// `corrupted_screens` and excluded. Missing files are skipped without a report.
pub async fn screen_calibrations_from_dir_async(dir: &Path) -> ScreenCalibrationsResult {
    let mut calibrations = arrayvec::ArrayVec::new();
    let mut corrupted_screens = Vec::new();

    for i in 0..=odyssey_common::MAX_SCREEN_ID {
        let path = dir.join(screen_file_name(i));
        let txt = match fs::read_to_string(&path).await {
            Ok(txt) => txt,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                tracing::error!(
                    "Failed to read screen calibration for screen {}: {}. Ignoring.",
                    i,
                    e
                );
                corrupted_screens.push((i, path, e.to_string()));
                continue;
            }
        };
        tracing::info!("Loading screen calibration from {}", path.display());
        let parsed = json5::from_str::<ScreenCalibration<f32>>(&txt)
            .map_err(|error| error.to_string())
            .and_then(|calibration| {
                calibration
                    .validate()
                    .map(|()| calibration)
                    .map_err(|error| error.to_string())
            });
        match parsed {
            Ok(cal) => {
                calibrations.push((i, cal));
            }
            Err(e) => {
                tracing::error!(
                    "Corrupted screen calibration for screen {}: {}. Ignoring.",
                    i,
                    e
                );
                corrupted_screens.push((i, path, e));
            }
        }
    }

    ScreenCalibrationsResult {
        calibrations,
        corrupted_screens,
    }
}

type AccessoryMapWrap = HexKeyMapN<AccessoryInfo, 6>;

fn accessory_map_path() -> Result<PathBuf, ConfigError> {
    let dir = config_root()?;
    Ok(dir.join("accessory_map.json"))
}

pub async fn accessory_map_async() -> ConfigLoadResult<HashMap<[u8; 6], AccessoryInfo>> {
    let path = match accessory_map_path() {
        Ok(p) => p,
        Err(e) => {
            tracing::error!("Failed to get accessory map path: {}", e);
            return ConfigLoadResult::NotFoundUsingDefault;
        }
    };

    match fs::try_exists(&path).await {
        Ok(true) => match fs::read_to_string(&path).await {
            Ok(txt) => match json5::from_str::<AccessoryMapWrap>(&txt) {
                Ok(HexKeyMapN(wrapped)) => ConfigLoadResult::Success(wrapped.into_iter().collect()),
                Err(e) => {
                    tracing::error!(
                        "Corrupted accessory map file at {}: {}. Using defaults.",
                        path.display(),
                        e
                    );
                    ConfigLoadResult::CorruptedUsingDefault {
                        path,
                        error: e.to_string(),
                    }
                }
            },
            Err(e) => {
                tracing::error!(
                    "Failed to read accessory map file at {}: {}. Using defaults.",
                    path.display(),
                    e
                );
                ConfigLoadResult::CorruptedUsingDefault {
                    path,
                    error: e.to_string(),
                }
            }
        },
        Ok(false) => {
            tracing::info!("Accessory map file not found, using default values");
            ConfigLoadResult::NotFoundUsingDefault
        }
        Err(e) => {
            tracing::error!("Failed to check if accessory map file exists: {}", e);
            ConfigLoadResult::CorruptedUsingDefault {
                path,
                error: e.to_string(),
            }
        }
    }
}

/// Saves the accessory map, replacing the saved one.
///
/// # Errors
/// Returns an error if the config directory is unavailable, encoding fails,
/// the saved file can't be read, or writing the file fails.
pub async fn accessory_map_save_async(
    map: &HashMap<[u8; 6], AccessoryInfo>,
) -> Result<(), ConfigError> {
    let path = accessory_map_path()?;
    let wrapped = HexKeyMapN(map.clone());
    let contents = json5::to_string(&wrapped)?;
    tokio::task::spawn_blocking(move || replace_accessory_map(&path, &contents)).await??;
    Ok(())
}

fn replace_accessory_map(path: &Path, contents: &str) -> std::io::Result<()> {
    saved_entries::<AccessoryInfo>(path)?;
    stage_file(path, contents.as_bytes())?
        .persist(path)
        .map(|_| ())
        .map_err(|error| error.error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_calibration_write_restores_offsets_when_screen_replace_fails() {
        let directory = tempfile::tempdir().unwrap();
        let offsets_path = directory.path().join("device_offsets.json");
        let screen_dir = directory.path().join("screens");
        std::fs::create_dir(&screen_dir).unwrap();
        let screen_path = screen_dir.join("screen_2.json");
        std::fs::create_dir(&screen_path).unwrap();
        let original_offsets = b"{}";
        std::fs::write(&offsets_path, original_offsets).unwrap();

        assert!(
            replace_calibration_pair(
                &offsets_path,
                &screen_path,
                [1; 6],
                Some(nalgebra::Isometry3::identity()),
                b"{new screen}",
            )
            .is_err()
        );

        assert_eq!(std::fs::read(&offsets_path).unwrap(), original_offsets);
        assert!(screen_path.is_dir());
    }

    #[test]
    fn saving_for_one_tracker_keeps_the_others_and_refuses_an_invalid_file() {
        let directory = tempfile::tempdir().unwrap();
        // The folder is missing on the first start.
        let path = directory
            .path()
            .join("odyssey")
            .join("device_shot_delays.json");
        let saved = || {
            let contents = std::fs::read_to_string(&path).unwrap();
            json5::from_str::<HexKeyMapN<u16, 6>>(&contents).unwrap().0
        };

        save_tracker_entry(&path, [1; 6], Some(5_u16)).unwrap();
        save_tracker_entry(&path, [2; 6], Some(7_u16)).unwrap();
        save_tracker_entry(&path, [1; 6], Some(9_u16)).unwrap();
        assert_eq!(saved(), HashMap::from([([1; 6], 9), ([2; 6], 7)]));
        save_tracker_entry::<u16>(&path, [1; 6], None).unwrap();
        assert_eq!(saved(), HashMap::from([([2; 6], 7)]));

        for invalid in ["", "{ '0x010101010101': 5"] {
            std::fs::write(&path, invalid).unwrap();
            save_tracker_entry(&path, [1; 6], Some(5_u16))
                .expect_err("an invalid file must not be replaced");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn saving_accessories_refuses_to_replace_a_file_it_cannot_read() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("accessory_map.json");
        replace_accessory_map(&path, "{}").unwrap();
        replace_accessory_map(&path, "{}").unwrap();
        let damaged = "{ '0x010101010101': {";
        std::fs::write(&path, damaged).unwrap();
        replace_accessory_map(&path, "{}").expect_err("the damaged file may be repaired");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
    }

    #[test]
    fn saving_for_several_trackers_at_once_keeps_every_entry() {
        const TRACKERS: u8 = 16;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("device_shot_delays.json");
        let barrier = std::sync::Barrier::new(usize::from(TRACKERS));
        std::thread::scope(|scope| {
            for id in 0..TRACKERS {
                let (path, barrier) = (&path, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    save_tracker_entry(path, [id; 6], Some(u16::from(id))).unwrap();
                });
            }
        });
        let contents = std::fs::read_to_string(&path).unwrap();
        let HexKeyMapN(saved) = json5::from_str::<HexKeyMapN<u16, 6>>(&contents).unwrap();
        let expected = (0..TRACKERS).map(|id| ([id; 6], u16::from(id))).collect();
        assert_eq!(saved, expected);
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn key() -> MonitorKey {
        MonitorKey {
            name: Some("DELL U2723QE".into()),
            x: -2560,
            y: 0,
            width: 2560,
            height: 1440,
        }
    }

    #[test]
    fn ui_state_round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("odyssey-ui-state-rt-{}", std::process::id()));
        let path = dir.join("nested").join("ui_state.json");
        let mut screen_groups = ScreenGroups::default();
        let screens =
            CalibratedScreens::new(vec![(0, odyssey_common::MarkerPower::High)], Vec::new());
        screen_groups.keep_up(&screens);
        let group = screen_groups.start().unwrap();
        screen_groups
            .set_exposure(
                group,
                ScreenExposurePreset {
                    exposure_us: 200,
                    gain: 4,
                },
                &screens,
            )
            .unwrap();
        let mut tracker = TrackerGroups::new([7; 6]);
        tracker.group = Some(group);
        screen_groups.set_tracker(tracker);
        let state = UiState {
            selected_monitor: Some(key()),
            calibration_screens: vec![MonitorScreen {
                monitor: key(),
                screen_id: 3,
                display: Some("DP-1".into()),
                identity: Some("edid".into()),
                device_path: Some("path".into()),
            }],
            display_kinds: vec![MonitorDisplayKind {
                monitor: key(),
                kind: DisplayKind::Projector,
            }],
            prefer_camera_size: true,
            reduce_motion: Some(true),
            tray_notice_seen: true,
            game_screens: BTreeMap::from([("game".into(), 3)]),
            firmware_updates: vec![FirmwareUpdateRecord {
                uuid: [7; 6],
                app_version: "0.1.2".into(),
                written: vec![UpdateImage::Bootloader],
            }],
            failed_firmware: vec![FailedFirmware {
                uuid: [7; 6],
                app_version: "0.1.3".into(),
                reason: FirmwareFailure::MotionSensor,
            }],
            screen_groups,
            power_groups: Vec::new(),
        };

        block_on(async {
            save_ui_state_to(&path, &state).unwrap();
            match load_ui_state_from(path.clone()).await {
                ConfigLoadResult::Success(loaded) => assert_eq!(loaded, state),
                other => panic!("expected Success, got {other:?}"),
            }
        });
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ui_state_ignores_the_removed_radio_ota_proofs() {
        let dir = std::env::temp_dir().join(format!("odyssey-ui-state-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        std::fs::write(
            &path,
            r#"{"prefer_camera_size":true,"radio_ota_bootloader_proofs":{"010203040506":{"app_version":"1.2.3","bootloader_version":"0.2.0"}}}"#,
        )
        .unwrap();

        match block_on(load_ui_state_from(path)) {
            ConfigLoadResult::Success(loaded) => assert!(loaded.prefer_camera_size),
            other => panic!("expected Success, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ui_state_moves_power_groups_to_named_groups_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui_state.json");
        std::fs::write(
            &path,
            r#"{"screen_groups":[{"uuid":[7,7,7,7,7,7],"active":"high","low":null,"high":{"exposure_us":200,"gain":4},"exposure":"auto"}]}"#,
        )
        .unwrap();
        let state = update_ui_state_at(&path, |state| state.tray_notice_seen = true).unwrap();
        let tracker = state.screen_groups.tracker([7; 6]).unwrap();
        assert_eq!(tracker.exposure, ExposureMode::Auto);
        let group = state.screen_groups.start();
        let exposure = state
            .screen_groups
            .resolved(&CalibratedScreens::default())
            .iter()
            .find(|saved| Some(saved.id) == group)
            .and_then(|saved| saved.exposure);
        let high = ScreenExposurePreset {
            exposure_us: 200,
            gain: 4,
        };
        assert_eq!(exposure, Some(high));
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved.get("screen_groups").is_none());
        assert!(saved.get("named_screen_groups").is_some());
        assert_eq!(update_ui_state_at(&path, |_| {}).unwrap(), state);
    }

    #[test]
    fn ui_state_missing_file_uses_default() {
        let path = std::env::temp_dir().join("odyssey-ui-state-missing/ui_state.json");
        let result = block_on(load_ui_state_from(path));
        assert!(matches!(result, ConfigLoadResult::NotFoundUsingDefault));
        assert_eq!(result.into_value(), UiState::default());
    }

    #[test]
    fn ui_state_corrupt_file_falls_back_to_default() {
        let dir = std::env::temp_dir().join(format!("odyssey-ui-state-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_state.json");
        std::fs::write(&path, "{ selected_monitor: [oops").unwrap();

        let result = block_on(load_ui_state_from(path));
        assert!(result.is_corrupted());
        assert_eq!(result.into_value(), UiState::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ui_state_edits_preserve_other_fields_and_refuse_corrupt_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui_state.json");
        let first = update_ui_state_at(&path, |state| {
            state.selected_monitor = Some(key());
        })
        .unwrap();
        let second = update_ui_state_at(&path, |state| {
            state.prefer_camera_size = true;
            state.remember_calibration_screen(link(key(), 2));
        })
        .unwrap();
        assert_eq!(second.selected_monitor, first.selected_monitor);
        assert_eq!(screen_of(&second, &key()), Some(2));
        assert!(second.prefer_camera_size);

        let invalid = "{ selected_monitor: [oops";
        std::fs::write(&path, invalid).unwrap();
        update_ui_state_at(&path, |state| state.prefer_camera_size = false)
            .expect_err("corrupt state must not be overwritten");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
    }

    #[test]
    fn concurrent_ui_state_edits_do_not_replace_unrelated_fields() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ui_state.json");
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                barrier.wait();
                update_ui_state_at(&path, |state| state.selected_monitor = Some(key())).unwrap();
            });
            scope.spawn(|| {
                barrier.wait();
                update_ui_state_at(&path, |state| state.prefer_camera_size = true).unwrap();
            });
        });
        let saved: UiState = json5::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.selected_monitor, Some(key()));
        assert!(saved.prefer_camera_size);
    }

    #[test]
    fn ui_state_tolerates_missing_and_unknown_fields() {
        // Screens that shared a group before groups were saved stay together.
        let expected = UiState {
            screen_groups: ScreenGroups::from_older_file(),
            ..UiState::default()
        };
        assert_eq!(json5::from_str::<UiState>("{}").unwrap(), expected);
        let state: UiState = json5::from_str(r#"{ "from_a_newer_version": 3 }"#).unwrap();
        assert_eq!(state, expected);
    }

    fn other_key() -> MonitorKey {
        MonitorKey {
            x: 0,
            name: Some("LG 27GP950".into()),
            ..key()
        }
    }

    fn link(monitor: MonitorKey, screen_id: u8) -> MonitorScreen {
        MonitorScreen {
            monitor,
            screen_id,
            display: None,
            identity: None,
            device_path: None,
        }
    }

    fn screen_of(state: &UiState, monitor: &MonitorKey) -> Option<u8> {
        state
            .calibration_screens
            .iter()
            .find(|link| &link.monitor == monitor)
            .map(|link| link.screen_id)
    }

    #[test]
    fn remembered_screen_is_per_monitor_and_replaced_on_recalibration() {
        let mut state = UiState::default();

        state.remember_calibration_screen(link(key(), 2));
        state.remember_calibration_screen(link(other_key(), 4));
        assert_eq!(screen_of(&state, &key()), Some(2));
        assert_eq!(screen_of(&state, &other_key()), Some(4));

        state.remember_calibration_screen(link(key(), 1));
        assert_eq!(screen_of(&state, &key()), Some(1));
        assert_eq!(state.calibration_screens.len(), 2);
    }

    #[test]
    fn saving_over_a_screen_takes_it_from_the_monitor_that_had_it() {
        let mut state = UiState::default();
        state.remember_calibration_screen(link(key(), 2));
        state.remember_calibration_screen(link(other_key(), 2));
        assert_eq!(screen_of(&state, &key()), None);
        assert_eq!(screen_of(&state, &other_key()), Some(2));
    }

    #[test]
    fn monitors_in_one_place_each_keep_their_link() {
        let on = |connector: &str, screen_id| MonitorScreen {
            display: Some(connector.into()),
            ..link(key(), screen_id)
        };
        let mut state = UiState::default();
        state.remember_calibration_screen(link(key(), 0));
        state.remember_calibration_screen(on("DP-1", 1));
        assert_eq!(state.calibration_screens, [on("DP-1", 1)]);
        state.remember_calibration_screen(on("DP-2", 2));
        assert_eq!(state.calibration_screens, [on("DP-1", 1), on("DP-2", 2)]);
        state.remember_calibration_screen(on("DP-1", 3));
        assert_eq!(state.calibration_screens, [on("DP-2", 2), on("DP-1", 3)]);
    }

    #[test]
    fn firmware_update_record_is_per_unit_replaced_forgotten_and_loads_when_absent() {
        let record = |uuid: u8, written: &[UpdateImage]| FirmwareUpdateRecord {
            uuid: [uuid; 6],
            app_version: "0.1.2".into(),
            written: written.to_vec(),
        };
        let mut state = UiState::default();
        state.remember_firmware_update(record(1, &[]));
        state.remember_firmware_update(record(2, &[]));
        state.remember_firmware_update(record(1, &[UpdateImage::NetCore]));
        assert_eq!(state.firmware_updates.len(), 2);
        assert_eq!(
            state.firmware_update([1; 6]),
            Some(&record(1, &[UpdateImage::NetCore]))
        );
        let reloaded: UiState = json5::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(reloaded, state);
        state.forget_firmware_update([1; 6]);
        assert_eq!(state.firmware_update([1; 6]), None);
        assert_eq!(state.firmware_update([2; 6]), Some(&record(2, &[])));
        assert_eq!(
            json5::from_str::<UiState>(r#"{ "prefer_camera_size": true }"#)
                .unwrap()
                .firmware_updates,
            []
        );
    }

    #[test]
    fn display_kind_is_remembered_per_monitor_and_replaced() {
        let mut state = UiState::default();
        assert_eq!(state.display_kind(&key()), None);
        state.remember_display_kind(key(), DisplayKind::Projector);
        state.remember_display_kind(other_key(), DisplayKind::Flat);
        assert_eq!(state.display_kind(&key()), Some(DisplayKind::Projector));
        assert_eq!(state.display_kind(&other_key()), Some(DisplayKind::Flat));
        state.remember_display_kind(key(), DisplayKind::Flat);
        assert_eq!(state.display_kind(&key()), Some(DisplayKind::Flat));
        assert_eq!(state.display_kinds.len(), 2);
    }

    #[test]
    fn display_kind_is_written_in_plain_words() {
        let json = serde_json::to_string(&DisplayKind::Projector).unwrap();
        assert_eq!(json, "\"projector\"");
        assert_eq!(
            json5::from_str::<DisplayKind>("\"flat\"").unwrap(),
            DisplayKind::Flat
        );
    }

    #[test]
    fn ui_state_written_before_screens_existed_still_loads() {
        let state: UiState = json5::from_str(
            r#"{ "selected_monitor": { "name": null, "x": 0, "y": 0, "width": 1920, "height": 1080 } }"#,
        )
        .unwrap();
        assert!(state.selected_monitor.is_some());
        assert_eq!(state.calibration_screens, vec![]);
        assert_eq!(state.display_kinds, vec![]);
    }
}
