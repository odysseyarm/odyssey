use std::sync::atomic::{AtomicU64, Ordering};

use backon::{ConstantBuilder, Retryable as _};
use nalgebra::{Matrix3, Point3, UnitQuaternion};

use super::*;

/// Calibration whose homography diagonal is `scale`, so tests tell
/// versions apart.
fn cal(scale: f32) -> ScreenCalibration<f32> {
    ScreenCalibration {
        marker_power: odyssey_common::MarkerPower::default(),
        surface: None,
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::new(scale, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, 1.0),
        object_points: [Point3::new(0.0, 0.0, 0.0); 6],
    }
}

/// Gives every write a distinct mtime so tests do not depend on the
/// filesystem's timestamp granularity.
fn bump_mtime(path: &Path) {
    static CLOCK: AtomicU64 = AtomicU64::new(1);
    let t = SystemTime::UNIX_EPOCH + Duration::from_secs(CLOCK.fetch_add(1, Ordering::Relaxed));
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn save(dir: &Path, id: u8, scale: f32) {
    let path =
        odyssey_autocalib::session::save_calibration(dir, ScreenId::new(id), &cal(scale)).unwrap();
    bump_mtime(&path);
}

fn write_raw(dir: &Path, id: u8, contents: &str) {
    let path = dir.join(screen_file_name(ScreenId::new(id)));
    std::fs::write(&path, contents).unwrap();
    bump_mtime(&path);
}

fn scale_of(active: &Calibrations, id: u8) -> Option<f32> {
    let screen = active.get(ScreenId::new(id))?;
    Some(screen.homography[(0, 0)])
}

/// Starts a watcher over `dir` and an empty published set, the way
/// `run_server` does with its initial load.
async fn start(dir: &Path) -> (ScreenCalibrationWatcher, ScreenCalibrations) {
    let watcher = ScreenCalibrationWatcher::new(dir.to_owned()).await;
    let loaded = screen_calibrations_from_dir_async(dir).await;
    (
        watcher,
        ScreenCalibrations::new(loaded.calibrations.into_iter().collect()),
    )
}

/// Polls until a change applies. The first differing scan only arms the
/// debounce, so a change needs exactly two polls.
async fn settle(watcher: &mut ScreenCalibrationWatcher, target: &ScreenCalibrations) -> Reload {
    assert_eq!(
        watcher.poll_once(target).await,
        None,
        "applied without debounce"
    );
    watcher
        .poll_once(target)
        .await
        .expect("change did not apply")
}

#[tokio::test]
async fn creating_a_file_adds_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let (mut watcher, target) = start(dir.path()).await;
    assert_eq!(watcher.poll_once(&target).await, None);

    save(dir.path(), 2, 1.5);
    let reload = settle(&mut watcher, &target).await;

    assert_eq!(
        reload,
        Reload {
            kept_previous: vec![]
        }
    );
    assert_eq!(scale_of(&target.load(), 2), Some(1.5));
    assert_eq!(watcher.poll_once(&target).await, None, "idle scan reloaded");
}

#[tokio::test]
async fn replacing_a_file_swaps_the_value_and_keeps_other_screens() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    save(dir.path(), 1, 7.0);
    let (mut watcher, target) = start(dir.path()).await;
    assert_eq!(scale_of(&target.load(), 0), Some(1.0));

    save(dir.path(), 0, 2.0);
    settle(&mut watcher, &target).await;

    assert_eq!(scale_of(&target.load(), 0), Some(2.0));
    assert_eq!(scale_of(&target.load(), 1), Some(7.0));
}

#[tokio::test]
async fn deleting_a_file_removes_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    save(dir.path(), 3, 3.0);
    let (mut watcher, target) = start(dir.path()).await;

    std::fs::remove_file(dir.path().join(screen_file_name(ScreenId::new(0)))).unwrap();
    settle(&mut watcher, &target).await;

    assert_eq!(scale_of(&target.load(), 0), None);
    assert_eq!(scale_of(&target.load(), 3), Some(3.0));
}

#[tokio::test]
async fn missing_directory_is_empty_and_appears_later() {
    let dir = tempfile::tempdir().unwrap();
    let screens = dir.path().join("screens");
    let mut watcher = ScreenCalibrationWatcher::new(screens.clone()).await;
    let target = ScreenCalibrations::default();
    assert_eq!(watcher.poll_once(&target).await, None);

    save(&screens, 1, 4.0);
    settle(&mut watcher, &target).await;

    assert_eq!(scale_of(&target.load(), 1), Some(4.0));
}

#[tokio::test]
async fn corrupt_file_keeps_the_previous_calibration_until_it_parses() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    save(dir.path(), 1, 5.0);
    let (mut watcher, target) = start(dir.path()).await;

    // A writer that truncated the file and has not filled it yet.
    write_raw(dir.path(), 0, "");
    let reload = settle(&mut watcher, &target).await;
    assert_eq!(reload.kept_previous, [ScreenId::new(0)]);
    assert_eq!(scale_of(&target.load(), 0), Some(1.0));
    assert_eq!(scale_of(&target.load(), 1), Some(5.0));

    // Valid JSON with a singular homography is as unusable as a partial file.
    write_raw(dir.path(), 0, &serde_json::to_string(&cal(0.0)).unwrap());
    let reload = settle(&mut watcher, &target).await;
    assert_eq!(reload.kept_previous, [ScreenId::new(0)]);
    assert_eq!(scale_of(&target.load(), 0), Some(1.0));

    // The writer finishes within the same timestamp granularity and keeps
    // the file length unchanged. A failed load must still be retried.
    let path = dir.path().join(screen_file_name(ScreenId::new(0)));
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, serde_json::to_string(&cal(9.0)).unwrap()).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let reload = watcher
        .poll_once(&target)
        .await
        .expect("failed load is retried");
    assert_eq!(reload.kept_previous, []);
    assert_eq!(scale_of(&target.load(), 0), Some(9.0));
}

#[tokio::test]
async fn an_unreadable_file_does_not_publish_the_same_calibrations_again() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    save(dir.path(), 1, 5.0);
    let (mut watcher, target) = start(dir.path()).await;
    let before = target.load();

    write_raw(dir.path(), 0, "not json");
    let reload = settle(&mut watcher, &target).await;
    assert_eq!(reload.kept_previous, [ScreenId::new(0)]);
    for _ in 0..3 {
        assert_eq!(watcher.poll_once(&target).await, None, "reported again");
    }
    assert!(Arc::ptr_eq(&before, &target.load()));

    save(dir.path(), 0, 2.0);
    settle(&mut watcher, &target).await;
    assert_eq!(scale_of(&target.load(), 0), Some(2.0));
    assert_eq!(watcher.poll_once(&target).await, None, "idle scan reloaded");
}

#[tokio::test]
async fn a_file_that_matches_the_active_calibration_is_not_published_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut watcher, target) = start(dir.path()).await;

    // The hub stores the calibration it saves without waiting for the watcher.
    let saved: Calibrations = [(ScreenId::new(2), cal(1.0 / 3.0))].into_iter().collect();
    save(dir.path(), 2, 1.0 / 3.0);
    target.store(Arc::new(saved));
    let before = target.load();
    settle(&mut watcher, &target).await;

    assert!(Arc::ptr_eq(&before, &target.load()));
}

#[tokio::test]
async fn corrupt_file_with_no_previous_calibration_stays_absent() {
    let dir = tempfile::tempdir().unwrap();
    let (mut watcher, target) = start(dir.path()).await;

    write_raw(dir.path(), 4, "not json");
    let reload = settle(&mut watcher, &target).await;

    assert_eq!(reload.kept_previous, []);
    assert_eq!(scale_of(&target.load(), 4), None);
}

#[tokio::test]
async fn a_write_that_finishes_between_scans_never_exposes_the_partial_state() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    let (mut watcher, target) = start(dir.path()).await;

    write_raw(dir.path(), 0, "{ \"rotation\"");
    assert_eq!(watcher.poll_once(&target).await, None);
    save(dir.path(), 0, 2.0);
    assert_eq!(watcher.poll_once(&target).await, None);
    let reload = watcher
        .poll_once(&target)
        .await
        .expect("change did not apply");

    assert_eq!(reload.kept_previous, []);
    assert_eq!(scale_of(&target.load(), 0), Some(2.0));
}

#[tokio::test]
async fn a_change_that_reverts_before_it_settles_does_not_reload() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, 1.0);
    let (mut watcher, target) = start(dir.path()).await;
    let before = target.load();

    let path = dir.path().join(screen_file_name(ScreenId::new(0)));
    let original = std::fs::read(&path).unwrap();
    let meta = std::fs::metadata(&path).unwrap();
    std::fs::write(&path, b"{").unwrap();
    bump_mtime(&path);
    assert_eq!(watcher.poll_once(&target).await, None);
    std::fs::write(&path, original).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(meta.modified().unwrap())
        .unwrap();
    // Same mtime, length and inode as the applied state again.
    assert_eq!(watcher.poll_once(&target).await, None);
    assert_eq!(watcher.poll_once(&target).await, None);

    assert!(Arc::ptr_eq(&before, &target.load()));
}

#[tokio::test]
async fn run_applies_changes_and_stops_on_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let (mut watcher, target) = start(dir.path()).await;
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let (target, cancel) = (target.clone(), cancel.clone());
        async move {
            watcher
                .run_every(Duration::from_millis(10), target, cancel)
                .await;
        }
    });

    save(dir.path(), 5, 6.0);
    (|| async { scale_of(&target.load(), 5).ok_or("reload never happened") })
        .retry(
            ConstantBuilder::default()
                .with_delay(Duration::from_millis(10))
                // 1000 polls of 10 ms: about the 10 s the reload may take.
                .with_max_times(1000),
        )
        .await
        .unwrap();
    assert_eq!(scale_of(&target.load(), 5), Some(6.0));

    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("watcher ignored cancellation")
        .unwrap();
}
