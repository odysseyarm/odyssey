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
    ConfigFile, ScreenCalibrationsResult, screen_calibrations_from_dir_async, screen_file_name,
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
        has_unreadable: !loaded.unreadable.is_empty(),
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
    let is_unreadable = |id| {
        let mut unreadable = loaded.unreadable.iter();
        unreadable.any(|found| found.file == ConfigFile::ScreenCalibration(id))
    };
    let mut merged = Vec::new();
    let mut kept_previous = Vec::new();
    for id in ScreenId::all() {
        let fresh = loaded.calibrations.iter().find(|(i, _)| *i == id);
        let entry = if let Some(entry) = fresh {
            Some(entry.clone())
        } else if is_unreadable(id) {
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
mod tests;
