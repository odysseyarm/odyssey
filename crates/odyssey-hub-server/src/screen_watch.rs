//! Hot reload of `screens/screen_<id>.json`.
//!
//! The calibration wizard and hand edits write these files while the hub is running. A cheap mtime poll picks up the changes, since
//! `notify` is not in the dependency tree and six `stat` calls a second cost nothing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use arrayvec::ArrayVec;
use odyssey_common::{ScreenCalibration, ScreenId};
use odyssey_hub_common::config::{
    ScreenCalibrationsResult, screen_calibrations_from_dir_async, screen_file_name,
};
use tokio::sync::{Mutex, MutexGuard, watch};
use tokio_util::sync::CancellationToken;

use crate::look_alikes::calibrated_screens;

pub(crate) static CALIBRATION_WRITE_LOCK: Mutex<()> = Mutex::const_new(());

/// Waits until the hub neither reads nor writes screen calibrations, and keeps it that way until
/// the guard drops.
///
/// An app that runs the hub takes this for each calibration it writes. The hub checks that a
/// correction still belongs to the saved calibration and then writes it, and a calibration that
/// was saved in between would be lost.
///
/// # Panics
///
/// Panics in async code, because it blocks the thread.
pub fn lock_calibrations_blocking() -> MutexGuard<'static, ()> {
    CALIBRATION_WRITE_LOCK.blocking_lock()
}

/// Time between scans. A change has to look identical on two consecutive scans
/// before it loads, so a write takes between one and two intervals to apply.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The calibrated screens. It has room for every one that a hub tracks.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Calibrations(CvCalibrations);

/// The list as `odyssey-cv` takes it, which knows screens by their bare numbers.
type CvCalibrations = ArrayVec<(u8, ScreenCalibration<f32>), { ScreenId::COUNT }>;

impl Calibrations {
    pub(crate) fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = (ScreenId, &ScreenCalibration<f32>)> + Clone {
        self.0
            .iter()
            .map(|(id, screen)| (ScreenId::new(*id), screen))
    }

    pub(crate) fn get(&self, id: ScreenId) -> Option<&ScreenCalibration<f32>> {
        self.iter()
            .find(|(other, _)| *other == id)
            .map(|(_, screen)| screen)
    }

    pub(crate) fn get_mut(&mut self, id: ScreenId) -> Option<&mut ScreenCalibration<f32>> {
        let mut screens = self.0.iter_mut();
        screens
            .find(|(other, _)| *other == id.get())
            .map(|(_, screen)| screen)
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// For the tracker, which looks at it for every frame. So this copies nothing.
    pub(crate) const fn for_cv(&self) -> &CvCalibrations {
        &self.0
    }
}

impl FromIterator<(ScreenId, ScreenCalibration<f32>)> for Calibrations {
    fn from_iter<T: IntoIterator<Item = (ScreenId, ScreenCalibration<f32>)>>(iter: T) -> Self {
        let screens = iter.into_iter();
        Self(screens.map(|(id, screen)| (id.get(), screen)).collect())
    }
}

/// The calibrations the hub uses. Clones share them, and a new list replaces the old one whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScreenCalibrations(watch::Sender<Arc<Calibrations>>);

impl ScreenCalibrations {
    pub(crate) fn new(calibrations: Calibrations) -> Self {
        Self(watch::Sender::new(Arc::new(calibrations)))
    }

    pub(crate) fn load(&self) -> Arc<Calibrations> {
        Arc::clone(&self.0.borrow())
    }

    /// Uses `calibrations` from now on and tells every subscriber.
    pub(crate) fn store(&self, calibrations: Arc<Calibrations>) {
        self.0.send_replace(calibrations);
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<Calibrations>> {
        self.0.subscribe()
    }
}

/// What a scan can tell about a file without reading it. `None` means the file
/// is absent. The inode is part of it because an atomic replace can land inside
/// the filesystem's mtime granularity with an unchanged length.
type Fingerprint = Option<(SystemTime, u64, u64)>;
type Fingerprints = [Fingerprint; ScreenId::COUNT];

/// Outcome of a reload that was applied.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reload {
    /// Screens whose file failed to load and whose previous calibration stays active.
    pub kept_previous: Vec<ScreenId>,
}

pub(crate) struct ScreenCalibrationWatcher {
    dir: PathBuf,
    /// Fingerprints of the last fully successful load.
    applied: Fingerprints,
    /// A differing scan seen once. It loads when the next scan matches it.
    pending: Option<Fingerprints>,
    /// Whether `pending` was loaded before and left a file unreadable.
    retrying: bool,
}

impl ScreenCalibrationWatcher {
    /// Snapshots the directory. Call it before the initial load so a write that
    /// lands in between still counts as a change.
    pub(crate) async fn new(dir: PathBuf) -> Self {
        let applied = scan(&dir).await;
        Self {
            dir,
            applied,
            pending: None,
            retrying: false,
        }
    }

    /// Polls until `cancel` fires, publishing changes into `target`.
    pub(crate) async fn run(mut self, target: ScreenCalibrations, cancel: CancellationToken) {
        self.run_every(POLL_INTERVAL, target, cancel).await;
    }

    async fn run_every(
        &mut self,
        period: Duration,
        target: ScreenCalibrations,
        cancel: CancellationToken,
    ) {
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = interval.tick() => {
                    if let Some(reload) = self.poll_once(&target).await {
                        log_reload(&target.load(), &reload);
                    }
                }
            }
        }
    }

    /// Scans once and applies a change that has held still since the previous
    /// scan. Returns `None` when nothing was applied, and when another try at an
    /// unreadable file changed nothing.
    ///
    /// The wait for a stable scan covers writers that truncate and then fill a
    /// file. A file that is still unreadable after that never replaces a good
    /// calibration: the previous one stays active until the file parses.
    async fn poll_once(&mut self, target: &ScreenCalibrations) -> Option<Reload> {
        let _write_guard = CALIBRATION_WRITE_LOCK.lock().await;
        let current = scan(&self.dir).await;
        if current == self.applied {
            self.pending = None;
            self.retrying = false;
            return None;
        }
        if self.pending.as_ref() != Some(&current) {
            self.pending = Some(current);
            self.retrying = false;
            return None;
        }
        self.pending = None;

        let loaded = load_into(&self.dir, target).await;
        let same_failure = self.retrying && loaded.has_unreadable && !loaded.changed;
        self.retrying = loaded.has_unreadable;
        if loaded.has_unreadable {
            // Read failures can clear without changing mtime/length/inode (for
            // example permissions, or completing a same-sized partial write).
            // Keep the stable scan pending so the next poll can try again.
            self.pending = Some(current);
        } else {
            self.applied = current;
        }
        (!same_failure).then_some(Reload {
            kept_previous: loaded.kept_previous,
        })
    }
}

struct Loaded {
    /// Screens that kept their previous calibration.
    kept_previous: Vec<ScreenId>,
    has_unreadable: bool,
    /// Whether a new list was published.
    changed: bool,
}

/// Loads the files and publishes the calibrations if they differ from the active ones. The
/// trackers take every new list for a new calibration, and drop what they learned about the old
/// one. The caller holds [`CALIBRATION_WRITE_LOCK`].
async fn load_into(dir: &Path, target: &ScreenCalibrations) -> Loaded {
    let loaded = screen_calibrations_from_dir_async(dir).await;
    let active = target.load();
    let (merged, kept_previous) = merge(&active, &loaded);
    let changed = merged != *active;
    if changed {
        let merged = Arc::new(merged);
        // Comparing the screens takes a while the first time. Do it here, so no tracker waits
        // for it.
        let screens = Arc::clone(&merged);
        let _ = tokio::task::spawn_blocking(move || calibrated_screens(&screens)).await;
        target.store(merged);
    }
    Loaded {
        kept_previous,
        has_unreadable: !loaded.corrupted_screens.is_empty(),
        changed,
    }
}

fn log_reload(active: &Calibrations, reload: &Reload) {
    for id in &reload.kept_previous {
        tracing::warn!(
            "Screen {} calibration file is unreadable; keeping the previous calibration",
            id.get()
        );
    }
    tracing::info!(
        "Screen calibrations reloaded; active screens: {:?}",
        active.iter().map(|(id, _)| id.get()).collect::<Vec<_>>()
    );
}

/// Combines a fresh load with the active calibrations: a file that loaded
/// replaces its screen, a missing file removes it, an unreadable file keeps it.
fn merge(
    previous: &Calibrations,
    loaded: &ScreenCalibrationsResult,
) -> (Calibrations, Vec<ScreenId>) {
    let mut merged = Vec::new();
    let mut kept_previous = Vec::new();
    for id in ScreenId::all() {
        let fresh = loaded.calibrations.iter().find(|(i, _)| *i == id);
        let entry = if let Some(entry) = fresh {
            Some(entry.clone())
        } else if loaded.corrupted_screens.iter().any(|(i, _, _)| *i == id) {
            let old = previous.get(id).map(|screen| (id, screen.clone()));
            if old.is_some() {
                kept_previous.push(id);
            }
            old
        } else {
            None
        };
        if let Some(entry) = entry {
            merged.push(entry);
        }
    }
    (merged.into_iter().collect(), kept_previous)
}

async fn scan(dir: &Path) -> Fingerprints {
    let mut out = [None; ScreenId::COUNT];
    for (id, slot) in ScreenId::all().zip(&mut out) {
        // Any metadata failure reads as absent. The loader decides what an unreadable
        // file means.
        if let Ok(meta) = tokio::fs::metadata(dir.join(screen_file_name(id))).await {
            *slot = meta.modified().ok().map(|m| (m, meta.len(), inode(&meta)));
        }
    }
    out
}

#[cfg(unix)]
fn inode(meta: &std::fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(meta)
}

#[cfg(not(unix))]
fn inode(_: &std::fs::Metadata) -> u64 {
    0
}

#[cfg(test)]
mod tests {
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
            odyssey_autocalib::session::save_calibration(dir, ScreenId::new(id), &cal(scale))
                .unwrap();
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
}
