use std::collections::HashMap;
use std::sync::Arc;

use nalgebra::Translation3;
use odyssey_hub_common::config::{
    ConfigFile, ConfigLoadResult, SavedZero, UnreadableConfig, accessory_map_async,
    device_shot_lookbacks_async, screen_calibrations_async, screens_dir, sight_offsets_async,
    ui_state_async, zeros_async,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::accessory_store::AccessoryStore;
use crate::device_tasks::ZeroAnchor;
use crate::look_alikes::calibrated_screens;
use crate::screen_group_store::ScreenGroupStore;
use crate::screen_watch::{ScreenCalibrationWatcher, ScreenCalibrations};

/// What the hub reads from the user's config files at startup.
///
/// A file that can't be read never stops the hub: its default is used, and the app shows
/// `unreadable` to the user.
pub(crate) struct StartupConfig {
    pub screen_calibrations: ScreenCalibrations,
    pub screen_groups: ScreenGroupStore,
    pub zeros: HashMap<[u8; 6], SavedZero<ZeroAnchor>>,
    pub sight_offsets: Arc<Mutex<HashMap<[u8; 6], Translation3<f32>>>>,
    pub device_shot_lookbacks: HashMap<[u8; 6], u16>,
    pub accessories: AccessoryStore,
    pub unreadable: Vec<UnreadableConfig>,
}

impl StartupConfig {
    /// Loads every config file. Calibrations written while the hub runs (wizard,
    /// hand edits) apply without a restart: a watcher task keeps `screen_calibrations`
    /// current until `screen_watch_cancel` fires.
    pub(crate) async fn load(screen_watch_cancel: CancellationToken) -> Self {
        // The watcher snapshots the directory first so a write during the initial
        // load is seen as a change afterwards.
        let screen_watcher = match screens_dir() {
            Ok(dir) => Some(ScreenCalibrationWatcher::new(dir).await),
            Err(e) => {
                tracing::warn!("Screen calibrations will not hot reload: {}", e);
                None
            }
        };
        let screen_result = screen_calibrations_async().await;
        let mut unreadable = screen_result.unreadable;
        let screen_calibrations =
            ScreenCalibrations::new(screen_result.calibrations.into_iter().collect());
        tracing::info!(
            "Screen calibrations loaded: {:?}",
            screen_calibrations.load()
        );

        if let Some(watcher) = screen_watcher {
            // Best effort: the watcher cannot fail, and the caller's cancel stops it.
            tokio::spawn(watcher.run(screen_calibrations.clone(), screen_watch_cancel.clone()));
        }
        // Desktop reads the same file and reports it when it can't be read.
        let screen_groups =
            ScreenGroupStore::saved(ui_state_async().await.into_value().screen_groups);
        // Before any tracker connects, so none starts on a group that is about to change.
        screen_groups
            .keep_up(&calibrated_screens(&screen_calibrations.load()))
            .await;
        tokio::spawn(
            screen_groups
                .clone()
                .keep_up_with(screen_calibrations.clone(), screen_watch_cancel),
        );

        let zeros = take_value(zeros_async().await, ConfigFile::Zeros, &mut unreadable);
        let sight_offsets = take_value(
            sight_offsets_async().await,
            ConfigFile::SightOffsets,
            &mut unreadable,
        );
        let device_shot_lookbacks = take_value(
            device_shot_lookbacks_async().await,
            ConfigFile::ShotLookbacks,
            &mut unreadable,
        );
        let accessories = take_value(
            accessory_map_async().await,
            ConfigFile::Accessories,
            &mut unreadable,
        );

        Self {
            screen_calibrations,
            screen_groups,
            zeros,
            sight_offsets: Arc::new(Mutex::new(sight_offsets)),
            device_shot_lookbacks,
            accessories: AccessoryStore::saved(accessories),
            unreadable,
        }
    }
}

/// Unwraps a loaded config, recording a file that couldn't be read (whose default is used).
fn take_value<T: Default>(
    result: ConfigLoadResult<T>,
    file: ConfigFile,
    unreadable: &mut Vec<UnreadableConfig>,
) -> T {
    unreadable.extend(result.unreadable(file));
    result.into_value()
}
