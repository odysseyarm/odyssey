//! Settings files in the user config directory: per-tracker shot lookbacks and zeros, screen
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
pub use odyssey_common::{MarkerPower, ScreenId, screen_file_name};
pub use odyssey_tracker_exposure::{ExposureMode, ScreenExposurePreset};
use tokio::fs;

use crate::accessory::AccessoryInfo;
use crate::hexkeymap::HexKeyMapN;

mod screen_groups;

pub use screen_groups::{
    Arrangement, CalibratedScreens, ScreenGroup, ScreenGroupChange, ScreenGroupError,
    ScreenGroupId, ScreenGroups, ScreenPower, TrackerGroups, screens_label,
};

const ZEROS_FILE: &str = "device_offsets.json";
const SIGHT_OFFSETS_FILE: &str = "sight_offsets.json";
// The shot lookback was called shot delay, and saved values are still in this file.
const SHOT_LOOKBACKS_FILE: &str = "device_shot_delays.json";
const ACCESSORY_MAP_FILE: &str = "accessory_map.json";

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
    /// The thread that writes the file panicked, so the change may not have been saved.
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

/// A settings file that couldn't be read, so its default is used.
#[derive(Clone, Debug)]
pub struct UnreadableConfig {
    pub file: ConfigFile,
    pub path: PathBuf,
    pub reason: UnreadableReason,
}

/// Why a settings file couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UnreadableReason {
    /// It holds no valid settings. [`set_aside`] makes room for new ones.
    #[error("{0}")]
    Damaged(String),
    /// The system doesn't let Odyssey read it. The settings in it may be fine.
    #[error("{0}")]
    NoAccess(String),
}

/// What is in a settings file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFile {
    ShotLookbacks,
    Zeros,
    SightOffsets,
    ScreenCalibration(ScreenId),
    Accessories,
    /// Desktop's own choices, such as which display a calibration belongs to.
    UiState,
}

#[derive(Debug, Clone)]
pub enum ConfigLoadResult<T> {
    Success(T),
    UnreadableUsingDefault {
        path: PathBuf,
        reason: UnreadableReason,
    },
    NotFoundUsingDefault,
}

impl<T> ConfigLoadResult<T> {
    pub fn into_value(self) -> T
    where
        T: Default,
    {
        match self {
            Self::Success(val) => val,
            Self::UnreadableUsingDefault { .. } | Self::NotFoundUsingDefault => T::default(),
        }
    }

    /// Returns why `file` couldn't be read, if that is so.
    pub fn unreadable(&self, file: ConfigFile) -> Option<UnreadableConfig> {
        let Self::UnreadableUsingDefault { path, reason } = self else {
            return None;
        };
        Some(UnreadableConfig {
            file,
            path: path.clone(),
            reason: reason.clone(),
        })
    }
}

/// Renames a damaged settings file, such as `ui_state.json` to `ui_state.damaged-1.json`, so that
/// the next save starts a new one. Nothing can be saved in its place before.
///
/// Returns where the file is now, or `None` if it is already gone.
///
/// # Errors
/// Returns an error if the system doesn't let the file be renamed.
pub async fn set_aside(path: &Path) -> std::io::Result<Option<PathBuf>> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut names = (1_u32..).map(|number| format!("{stem}.damaged-{number}.json"));
    let free = names.find_map(|name| Some(path.with_file_name(name)).filter(|path| !path.exists()));
    let aside = free.ok_or(std::io::ErrorKind::AlreadyExists)?;
    match fs::rename(path, &aside).await {
        Ok(()) => Ok(Some(aside)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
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
    /// The screen last chosen on the Games page for each game, by game id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub game_screens: BTreeMap<String, ScreenId>,
    /// Which screens go together and where each tracker is. The hub is the only writer.
    #[serde(
        rename = "named_screen_groups",
        default = "ScreenGroups::from_older_file"
    )]
    pub screen_groups: ScreenGroups,
    /// Choices from before groups had names. Reading the file moves them to `screen_groups`.
    #[serde(rename = "screen_groups", skip_serializing_if = "Vec::is_empty")]
    power_groups: Vec<screen_groups::PowerGroups>,
    /// What a newer version of Odyssey saved here, kept for when it runs again.
    #[serde(flatten)]
    other: serde_json::Map<String, serde_json::Value>,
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
    pub screen_id: ScreenId,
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

fn lock_files(lock: &std::sync::Mutex<()>) -> std::sync::MutexGuard<'_, ()> {
    // A panicked writer leaves the files whole, since they are only ever replaced.
    lock.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn update_ui_state_at(path: &Path, edit: impl FnOnce(&mut UiState)) -> std::io::Result<UiState> {
    // The worker, not its awaiting future, owns this guard: cancelling the caller
    // cannot let an older in-flight write land after a newer edit.
    let _guard = lock_files(&UI_STATE_WRITE_LOCK);
    let mut state = read_to_replace(path, parse_ui_state)?.unwrap_or_default();
    edit(&mut state);
    save_ui_state_to(path, &state)?;
    Ok(state)
}

async fn load_ui_state_from(path: PathBuf) -> ConfigLoadResult<UiState> {
    load_file(path, parse_ui_state).await
}

/// Reads and parses a settings file.
///
/// Only a missing file counts as "nothing saved yet". One that is there but can't be read or
/// parsed is reported with its path, so the user can repair it.
async fn load_file<T>(
    path: PathBuf,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> ConfigLoadResult<T> {
    let reason = match fs::read_to_string(&path).await {
        Ok(contents) => match parse(&contents) {
            Ok(value) => {
                tracing::info!("Loaded {}", path.display());
                return ConfigLoadResult::Success(value);
            }
            Err(error) => UnreadableReason::Damaged(error),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!("No {} yet, using defaults", path.display());
            return ConfigLoadResult::NotFoundUsingDefault;
        }
        // It isn't text.
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            UnreadableReason::Damaged(error.to_string())
        }
        Err(error) => UnreadableReason::NoAccess(error.to_string()),
    };
    tracing::error!(
        "Failed to load {}: {reason}. Using defaults.",
        path.display()
    );
    ConfigLoadResult::UnreadableUsingDefault { path, reason }
}

/// Parses a settings file. The error is one line that says where it is.
fn parse<T: serde::de::DeserializeOwned>(contents: &str) -> Result<T, String> {
    json5::from_str(contents).map_err(|json5::Error::Message { msg, location }| {
        // The parser draws the place in the file. What it expected there comes last.
        let cause = msg.lines().last().unwrap_or_default();
        let cause = cause.trim_start_matches([' ', '=']);
        match location {
            Some(at) => format!("Line {}, column {}: {cause}", at.line, at.column),
            None => cause.to_owned(),
        }
    })
}

fn parse_ui_state(contents: &str) -> Result<UiState, String> {
    let mut state: UiState = parse(contents)?;
    state
        .screen_groups
        .adopt(std::mem::take(&mut state.power_groups));
    state.screen_groups.adopt_tracker_choices();
    Ok(state)
}

fn save_ui_state_to(path: &Path, state: &UiState) -> std::io::Result<()> {
    replace_file(path, &serde_json::to_vec_pretty(state)?)
}

/// Reads a file that is about to be replaced. Returns what it holds, or `None` without a file.
///
/// A file that can't be read is an error, because replacing it would lose what is in it.
fn read_to_replace<T>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<T, String>,
) -> std::io::Result<Option<T>> {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let value = parse(&contents).map_err(|error| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "Refusing to overwrite invalid settings at {}: {error}",
                path.display()
            ),
        )
    })?;
    Ok(Some(value))
}

fn replace_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    stage_file(path, contents)?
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

pub async fn device_shot_lookbacks_async() -> ConfigLoadResult<HashMap<[u8; 6], u16>> {
    load_tracker_entries(SHOT_LOOKBACKS_FILE).await
}

/// Loads a file with one entry per tracker or accessory.
async fn load_tracker_entries<T: serde::de::DeserializeOwned>(
    file: &str,
) -> ConfigLoadResult<HashMap<[u8; 6], T>> {
    let path = match config_root() {
        Ok(dir) => dir.join(file),
        Err(e) => {
            tracing::error!("Failed to get config directory: {e}");
            return ConfigLoadResult::NotFoundUsingDefault;
        }
    };
    load_file(path, |contents| {
        parse(contents).map(|HexKeyMapN(entries)| entries)
    })
    .await
}

/// Saves the shot lookback of one tracker, in milliseconds, keeping the other saved lookbacks.
///
/// # Errors
/// Returns an error if the config directory is unavailable, the saved lookbacks can't be read, or
/// writing the file fails.
pub async fn device_shot_lookback_save_async(
    uuid: [u8; 6],
    lookback: u16,
) -> Result<(), ConfigError> {
    let path = config_root()?.join(SHOT_LOOKBACKS_FILE);
    tokio::task::spawn_blocking(move || save_tracker_entry(&path, uuid, Some(lookback))).await??;
    Ok(())
}

/// Held while a file with an entry per tracker or accessory is read, changed and replaced. The
/// blocking worker holds it, so a cancelled caller can't let an older write land after a newer one.
static TRACKER_FILE_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets or removes one tracker's entry in the file at `path`.
fn save_tracker_entry<T: serde::Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    uuid: [u8; 6],
    value: Option<T>,
) -> std::io::Result<()> {
    let _guard = lock_files(&TRACKER_FILE_WRITE_LOCK);
    let mut entries = saved_entries(path)?;
    match value {
        Some(value) => entries.0.insert(uuid, value),
        None => entries.0.remove(&uuid),
    };
    let changed = json5::to_string(&entries).map_err(std::io::Error::other)?;
    replace_file(path, changed.as_bytes())
}

/// The entries of a file that is about to be replaced.
fn saved_entries<T: serde::de::DeserializeOwned>(path: &Path) -> std::io::Result<HexKeyMapN<T, 6>> {
    let saved = read_to_replace(path, parse)?;
    Ok(saved.unwrap_or_else(|| HexKeyMapN(HashMap::new())))
}

/// Sight origin in tracker coordinates, in meters, when the mount has not been measured.
pub const DEFAULT_SIGHT_ORIGIN: nalgebra::Vector3<f32> = nalgebra::Vector3::new(0.0, -0.0635, 0.0);

/// The zero of a tracker as it is saved.
///
/// `T` is how it was taken, which only the hub reads. When that is missing or can't be read, the zero
/// itself still counts.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedZero<T> {
    #[serde(flatten)]
    pub offset: nalgebra::Isometry3<f32>,
    #[serde(
        default = "Option::default",
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none",
        bound(deserialize = "T: serde::de::DeserializeOwned")
    )]
    pub taken: Option<T>,
}

/// Reads a value that another version of Odyssey may have written in another form.
fn readable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    use serde::Deserialize as _;

    let value = serde_json::Value::deserialize(deserializer)?;
    let read = serde_json::from_value(value);
    Ok(read.unwrap_or_else(|error| {
        tracing::warn!("How a zero was taken can't be read, so it stays as it is: {error}");
        None
    }))
}

pub async fn zeros_async<T: serde::de::DeserializeOwned>()
-> ConfigLoadResult<HashMap<[u8; 6], SavedZero<T>>> {
    load_tracker_entries(ZEROS_FILE).await
}

/// The sight offsets of trackers without a zero. A zero has its own.
pub async fn sight_offsets_async() -> ConfigLoadResult<HashMap<[u8; 6], nalgebra::Translation3<f32>>>
{
    load_tracker_entries(SIGHT_OFFSETS_FILE).await
}

/// Saves or removes the sight offset of one tracker without a zero, keeping the other saved ones.
///
/// # Errors
/// Returns an error if the config directory is unavailable, the saved sight offsets can't be read,
/// or writing the file fails.
pub async fn sight_offset_save_async(
    uuid: [u8; 6],
    sight_offset: Option<nalgebra::Translation3<f32>>,
) -> Result<(), ConfigError> {
    let path = config_root()?.join(SIGHT_OFFSETS_FILE);
    tokio::task::spawn_blocking(move || save_tracker_entry(&path, uuid, sight_offset)).await??;
    Ok(())
}

/// Saves the zero of one tracker, or removes its saved zero, keeping the zeros saved for others.
///
/// # Errors
/// Returns an error if the config directory is unavailable, the saved zeros can't be read, or
/// writing the file fails.
pub async fn zero_save_async<T>(
    uuid: [u8; 6],
    zero: Option<SavedZero<T>>,
) -> Result<(), ConfigError>
where
    T: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
{
    let path = config_root()?.join(ZEROS_FILE);
    tokio::task::spawn_blocking(move || save_tracker_entry(&path, uuid, zero)).await??;
    Ok(())
}

/// Returns the directory holding `screen_<id>.json`, one file per calibrated screen.
///
/// # Errors
/// Returns an error if the user config directory is unavailable.
pub fn screens_dir() -> Result<PathBuf, ConfigError> {
    Ok(config_root()?.join("screens"))
}

#[derive(Debug)]
pub struct ScreenCalibrationsResult {
    pub calibrations: arrayvec::ArrayVec<(ScreenId, ScreenCalibration<f32>), { ScreenId::COUNT }>,
    pub unreadable: Vec<UnreadableConfig>,
}

/// Loads every `screen_<id>.json` in the user's screens directory.
pub async fn screen_calibrations_async() -> ScreenCalibrationsResult {
    match screens_dir() {
        Ok(dir) => screen_calibrations_from_dir_async(&dir).await,
        Err(e) => {
            tracing::error!("Failed to get config directory: {}", e);
            ScreenCalibrationsResult {
                calibrations: arrayvec::ArrayVec::new(),
                unreadable: vec![],
            }
        }
    }
}

/// Loads every `screen_<id>.json` in `dir`, ordered by id.
///
/// Unreadable, malformed, or geometrically invalid calibrations are reported in
/// `unreadable` and excluded. Missing files are skipped without a report.
pub async fn screen_calibrations_from_dir_async(dir: &Path) -> ScreenCalibrationsResult {
    let mut calibrations = arrayvec::ArrayVec::new();
    let mut unreadable = Vec::new();
    for id in ScreenId::all() {
        let parse_valid = |contents: &str| {
            let calibration: ScreenCalibration<f32> = parse(contents)?;
            calibration.validate().map_err(|error| error.to_string())?;
            Ok(calibration)
        };
        let loaded = load_file(dir.join(screen_file_name(id)), parse_valid).await;
        unreadable.extend(loaded.unreadable(ConfigFile::ScreenCalibration(id)));
        if let ConfigLoadResult::Success(calibration) = loaded {
            calibrations.push((id, calibration));
        }
    }
    ScreenCalibrationsResult {
        calibrations,
        unreadable,
    }
}

pub async fn accessory_map_async() -> ConfigLoadResult<HashMap<[u8; 6], AccessoryInfo>> {
    load_tracker_entries(ACCESSORY_MAP_FILE).await
}

/// Saves the accessory map, replacing the saved one.
///
/// # Errors
/// Returns an error if the config directory is unavailable, encoding fails,
/// the saved file can't be read, or writing the file fails.
pub async fn accessory_map_save_async(
    map: &HashMap<[u8; 6], AccessoryInfo>,
) -> Result<(), ConfigError> {
    let path = config_root()?.join(ACCESSORY_MAP_FILE);
    let contents = json5::to_string(&HexKeyMapN(map.clone()))?;
    tokio::task::spawn_blocking(move || replace_accessory_map(&path, &contents)).await??;
    Ok(())
}

fn replace_accessory_map(path: &Path, contents: &str) -> std::io::Result<()> {
    let _guard = lock_files(&TRACKER_FILE_WRITE_LOCK);
    saved_entries::<AccessoryInfo>(path)?;
    replace_file(path, contents.as_bytes())
}

#[cfg(test)]
mod tests;
