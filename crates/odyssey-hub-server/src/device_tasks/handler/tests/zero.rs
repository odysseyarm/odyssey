//! Zeroing a tracker, and what is kept of it.

use std::collections::HashMap;
use std::sync::Arc;

use nalgebra::{Isometry3, Point2, Translation3};
use odyssey_common::ScreenId;
use odyssey_hub_common::config::{SavedZero, zero_save_async, zeros_async};
use odyssey_hub_common::zero::ZeroOutcome;
use tokio::sync::oneshot;

use super::{Harness, UUID, start_handler};
use crate::device_tasks::context::Calibrations;
use crate::device_tasks::messages::DeviceTaskMessage;
use crate::device_tasks::tracking::{ZeroAnchor, ZeroBasis};

#[tokio::test]
async fn zeroing_without_a_pose_reports_failure() {
    let mut harness = start_handler();
    let outcome = harness
        .zero(|reply| DeviceTaskMessage::Zero {
            translation: Some(Translation3::identity()),
            target: Point2::new(0.5, 0.5),
            tracking_event: None,
            reply,
        })
        .await;
    assert_eq!(outcome, ZeroOutcome::NoAim);
    assert!(harness.context.device_offsets.lock().await.is_empty());
}

const CONFIG_ROOT_ENV: &str = "ODYSSEY_ZERO_TEST_CONFIG_ROOT";

/// Zero results depend on the saved offsets file, so the scenarios run in a child process
/// whose config directory is a scratch one: the simulated config root is process-global.
#[test]
fn reset_and_clear_zero_follow_the_saved_offset() {
    if std::env::var_os(CONFIG_ROOT_ENV).is_some() {
        return;
    }
    let root = std::env::temp_dir().join(format!("odyssey-zero-test-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let (_crate, test) = concat!(module_path!(), "::zero_scenarios")
        .split_once("::")
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--include-ignored"])
        .env(CONFIG_ROOT_ENV, &root)
        .status()
        .unwrap();
    std::fs::remove_dir_all(&root).expect("scratch config removable");
    assert!(status.success());
}

async fn save_offset(uuid: [u8; 6], offset: Isometry3<f32>) {
    let zero = SavedZero::<ZeroAnchor> {
        offset,
        taken: None,
    };
    zero_save_async(uuid, Some(zero))
        .await
        .expect("the zero can be saved");
}

async fn saved_offsets() -> HashMap<[u8; 6], Isometry3<f32>> {
    let zeros = zeros_async::<ZeroAnchor>().await.into_value();
    let offsets = zeros.into_iter().map(|(uuid, zero)| (uuid, zero.offset));
    offsets.collect()
}

#[tokio::test]
#[ignore = "runs inside reset_and_clear_zero_follow_the_saved_offset"]
async fn zero_scenarios() {
    let root = std::env::var_os(CONFIG_ROOT_ENV).expect("started by the parent test");
    let root = std::path::PathBuf::from(root);
    odyssey_hub_common::config::set_simulation_config_root(root.clone()).unwrap();
    let saved = Isometry3::translation(0.0, 0.1, 0.0);
    let unsaved = Isometry3::translation(0.0, 0.0, 0.2);
    let mut harness = start_handler();
    let offset = |harness: &Harness| {
        let offsets = Arc::clone(&harness.context.device_offsets);
        async move { offsets.lock().await.get(&UUID).copied() }
    };

    // Nothing saved: reset drops the unsaved zero.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, None);

    // Saved: reset restores it after an unsaved zero.
    save_offset(UUID, saved).await;
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, Some(saved));

    // Clear removes the offset in memory and keeps the file, with a result that is not a save.
    let outcome = harness.zero(DeviceTaskMessage::ClearZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offset(&harness).await, None);
    let on_disk = saved_offsets().await;
    assert_eq!(on_disk.get(&UUID), Some(&saved));

    // Undo brings back the removed zero once.
    for want in [ZeroOutcome::Done, ZeroOutcome::NothingToPutBack] {
        let outcome = harness.zero(DeviceTaskMessage::UndoZeroChange).await;
        assert_eq!(outcome, want);
        assert_eq!(offset(&harness).await, Some(saved));
    }

    // It also brings back a zero that was never saved.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, unsaved);
    for change in [
        DeviceTaskMessage::ResetZero,
        DeviceTaskMessage::UndoZeroChange,
    ] {
        assert_eq!(harness.zero(change).await, ZeroOutcome::Done);
    }
    assert_eq!(offset(&harness).await, Some(unsaved));
    harness.context.device_offsets.lock().await.remove(&UUID);

    // Saving a removed zero removes the saved one too.
    assert_eq!(harness.save_zero().await, ZeroOutcome::Done);
    let disk = saved_offsets().await;
    assert_eq!(disk, HashMap::new());

    let other = [42; 6];
    save_offset(other, saved).await;
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(other, unsaved);
    let fitted = Isometry3::translation(0.021, -0.076, 0.);
    save_offset(UUID, fitted).await;
    let outcome = harness.zero(DeviceTaskMessage::ResetZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let screen = (
        ScreenId::new(1),
        odyssey_sim::synthetic_screen_calibration(),
    );
    let screens = Arc::new(Calibrations::from_iter([screen]));
    harness.context.screen_calibrations.store(screens);

    let pose = odyssey_hub_common::events::Pose {
        rotation: nalgebra::Matrix3::identity(),
        translation: nalgebra::Vector3::new(0.6, -0.34, 2.5),
    };
    let event = odyssey_hub_common::events::TrackingEvent {
        timestamp: 0,
        aimpoint: nalgebra::Vector2::zeros(),
        pose,
        aim_pose: pose,
        distance: 2.5,
        screen_id: ScreenId::new(1),
    };
    let zero = |translation| {
        move |reply| DeviceTaskMessage::Zero {
            translation,
            target: Point2::new(0.5, 0.5),
            tracking_event: Some(event),
            reply,
        }
    };
    let outcome = harness.zero(zero(None)).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let adjusted = offset(&harness).await.unwrap();
    assert_eq!(adjusted.translation, fitted.translation);
    assert!(adjusted.rotation.angle() > 0.01);

    // A boresighted tracker has an offset of zero, which is a measurement like any other.
    for translation in [Some(Translation3::identity()), None] {
        let outcome = harness.zero(zero(translation)).await;
        assert_eq!(outcome, ZeroOutcome::Done);
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::GetSightOffset(reply)).await;
        assert_eq!(answer.await.unwrap().unwrap(), Some([0.0, 0.0]));
    }
    assert_eq!(harness.save_zero().await, ZeroOutcome::Done);
    let disk = saved_offsets().await;
    assert_eq!(disk[&UUID].translation, Translation3::identity());
    assert_eq!(disk[&other], saved, "the other tracker's zero wasn't saved");

    // The sight offset belongs to the mount, so it stays for the next zero.
    harness
        .context
        .device_offsets
        .lock()
        .await
        .insert(UUID, fitted);
    let sight_offset = [fitted.translation.x, fitted.translation.y];
    for change in [
        Some(DeviceTaskMessage::ClearZero as fn(_) -> _),
        None,
        Some(DeviceTaskMessage::ResetZero),
    ] {
        let outcome = match change {
            Some(change) => harness.zero(change).await,
            None => harness.save_zero().await,
        };
        assert_eq!(outcome, ZeroOutcome::Done);
        assert_eq!(offset(&harness).await, None);
        let (reply, answer) = oneshot::channel();
        harness.send(DeviceTaskMessage::GetSightOffset(reply)).await;
        assert_eq!(answer.await.unwrap().unwrap(), Some(sight_offset));
    }
    let disk = odyssey_hub_common::config::sight_offsets_async()
        .await
        .into_value();
    assert_eq!(disk, HashMap::from([(UUID, fitted.translation)]));
    let outcome = harness.zero(zero(None)).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    let zero = offset(&harness).await.unwrap();
    assert_eq!(zero.translation, fitted.translation);

    // How a zero was taken is saved and comes back with it.
    let zero = SavedZero {
        offset: fitted,
        taken: Some(ZeroAnchor::example()),
    };
    zero_save_async(UUID, Some(zero.clone())).await.unwrap();
    for change in [Some(DeviceTaskMessage::ResetZero as fn(_) -> _), None] {
        let outcome = if let Some(change) = change {
            harness.zero(change).await
        } else {
            zero_save_async::<ZeroAnchor>(UUID, None).await.unwrap();
            harness.save_zero().await
        };
        assert_eq!(outcome, ZeroOutcome::Done);
        let saved = zeros_async().await.into_value();
        assert_eq!(saved.get(&UUID), Some(&zero));
    }

    // Nothing can be written once a folder is in the way of the file.
    let file = root.join("device_offsets.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("folder")).unwrap();
    let ZeroOutcome::NotSaved(problem) = harness.save_zero().await else {
        panic!("a zero that can't be written isn't saved");
    };
    let prefix = "reading or writing a settings file failed: ";
    assert!(
        problem
            .strip_prefix(prefix)
            .is_some_and(|cause| !cause.is_empty()),
        "{problem}"
    );
}

/// The next connection starts with other optics, so it has to know how the zero was taken.
#[tokio::test]
async fn a_tracker_that_comes_back_knows_how_its_zero_was_taken() {
    let rotation = nalgebra::UnitQuaternion::from_euler_angles(0.1, 0.2, 0.0);
    let basis = ZeroBasis::moved_to(rotation);
    let expected = format!("{basis:?}");
    let harness = start_handler();
    let bases = Arc::clone(&harness.context.zero_bases);
    // The handler's task has not run yet.
    bases.try_lock().unwrap().insert(UUID, basis);
    harness.barrier().await;
    assert!(bases.lock().await.is_empty(), "the handler has it");
    drop(harness.commands);
    harness.task.await.expect("the handler ends");
    assert_eq!(format!("{:?}", bases.lock().await[&UUID]), expected);
}

/// Desktop goes on offering the undo, so a tracker that comes back must still have the zero.
#[tokio::test]
async fn a_removed_zero_can_be_put_back_after_the_tracker_reconnects() {
    let zero = Isometry3::translation(0.0, 0.0, 0.2);
    let rotation = nalgebra::UnitQuaternion::from_euler_angles(0.1, 0.2, 0.0);
    let basis = ZeroBasis::moved_to(rotation);
    let expected = format!("{basis:?}");
    let mut harness = start_handler();
    let offsets = Arc::clone(&harness.context.device_offsets);
    let bases = Arc::clone(&harness.context.zero_bases);
    // The handler's task has not run yet.
    offsets.try_lock().unwrap().insert(UUID, zero);
    bases.try_lock().unwrap().insert(UUID, basis);
    let outcome = harness.zero(DeviceTaskMessage::ClearZero).await;
    assert_eq!(outcome, ZeroOutcome::Done);
    assert_eq!(offsets.lock().await.get(&UUID), None);

    // It is put back once, however often the tracker reconnects.
    for want in [ZeroOutcome::Done, ZeroOutcome::NothingToPutBack] {
        harness = harness.reconnect().await;
        let outcome = harness.zero(DeviceTaskMessage::UndoZeroChange).await;
        assert_eq!(outcome, want);
        assert_eq!(offsets.lock().await.get(&UUID), Some(&zero));
    }

    // How it was taken came back with it.
    drop(harness.commands);
    harness.task.await.expect("the handler ends");
    assert_eq!(format!("{:?}", bases.lock().await[&UUID]), expected);
}
