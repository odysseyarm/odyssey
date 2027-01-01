//! What the hub keeps per tracker in the user's settings. Simulated trackers have nothing there,
//! so that trying them out leaves the user's own files alone.

use nalgebra::Translation3;
use odyssey_hub_common::config::{
    ConfigError, SavedZero, device_shot_lookback_save_async, device_shot_lookbacks_async,
    sight_offset_save_async, sight_offsets_async, zero_save_async, zeros_async,
};

use crate::device_tasks::ZeroAnchor;
#[cfg(feature = "sim")]
use crate::sim::persists;

#[cfg(not(feature = "sim"))]
const fn persists(_uuid: [u8; 6]) -> bool {
    true
}

pub(crate) async fn saved_zero(uuid: [u8; 6]) -> Option<SavedZero<ZeroAnchor>> {
    if !persists(uuid) {
        return None;
    }
    zeros_async().await.into_value().remove(&uuid)
}

pub(crate) async fn save_zero(
    uuid: [u8; 6],
    zero: Option<SavedZero<ZeroAnchor>>,
) -> Result<(), ConfigError> {
    if !persists(uuid) {
        return Ok(());
    }
    zero_save_async(uuid, zero).await
}

/// The sight offset of a tracker without a zero.
pub(crate) async fn saved_sight_offset(uuid: [u8; 6]) -> Option<Translation3<f32>> {
    if !persists(uuid) {
        return None;
    }
    sight_offsets_async().await.into_value().get(&uuid).copied()
}

pub(crate) async fn save_sight_offset(
    uuid: [u8; 6],
    offset: Option<Translation3<f32>>,
) -> Result<(), ConfigError> {
    if !persists(uuid) {
        return Ok(());
    }
    sight_offset_save_async(uuid, offset).await
}

/// In milliseconds.
pub(crate) async fn saved_shot_lookback(uuid: [u8; 6]) -> Option<u16> {
    if !persists(uuid) {
        return None;
    }
    device_shot_lookbacks_async()
        .await
        .into_value()
        .get(&uuid)
        .copied()
}

pub(crate) async fn save_shot_lookback(uuid: [u8; 6], ms: u16) -> Result<(), ConfigError> {
    if !persists(uuid) {
        return Ok(());
    }
    device_shot_lookback_save_async(uuid, ms).await
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use std::collections::HashMap;

    use nalgebra::Isometry3;

    use super::*;

    const CONFIG_ROOT_ENV: &str = "ODYSSEY_TRACKER_SETTINGS_TEST_ROOT";

    /// The settings directory is fixed for a whole process, so the test gets one of its own.
    #[test]
    fn a_simulated_tracker_leaves_the_users_files_alone() {
        let root = tempfile::tempdir().unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tracker_settings::tests::saves_for_a_real_and_a_simulated_tracker",
                "--include-ignored",
            ])
            .env(CONFIG_ROOT_ENV, root.path())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[tokio::test]
    #[ignore = "runs inside a_simulated_tracker_leaves_the_users_files_alone"]
    async fn saves_for_a_real_and_a_simulated_tracker() {
        let root = std::env::var_os(CONFIG_ROOT_ENV).expect("started by the parent test");
        odyssey_hub_common::config::set_simulation_config_root(root.into()).unwrap();
        let real = [1, 2, 3, 4, 5, 6];
        let simulated = *b"SIM\0\0\x01";
        assert!(odyssey_sim::is_simulated(&simulated));
        let zero = SavedZero {
            offset: Isometry3::translation(0.0, 0.1, 0.0),
            taken: None,
        };
        let sight_offset = Translation3::new(0.0, 0.05, 0.0);
        for uuid in [real, simulated] {
            save_zero(uuid, Some(zero.clone())).await.unwrap();
            save_shot_lookback(uuid, 20).await.unwrap();
        }
        assert_eq!(
            zeros_async().await.into_value(),
            HashMap::from([(real, zero.clone())])
        );
        assert_eq!(
            device_shot_lookbacks_async().await.into_value(),
            HashMap::from([(real, 20)])
        );
        assert_eq!(saved_zero(real).await, Some(zero));
        assert_eq!(saved_zero(simulated).await, None);
        assert_eq!(saved_shot_lookback(real).await, Some(20));
        assert_eq!(saved_shot_lookback(simulated).await, None);

        for uuid in [real, simulated] {
            save_zero(uuid, None).await.unwrap();
            save_sight_offset(uuid, Some(sight_offset)).await.unwrap();
        }
        assert_eq!(
            sight_offsets_async().await.into_value(),
            HashMap::from([(real, sight_offset)])
        );
        assert_eq!(saved_sight_offset(real).await, Some(sight_offset));
        assert_eq!(saved_sight_offset(simulated).await, None);
    }
}
