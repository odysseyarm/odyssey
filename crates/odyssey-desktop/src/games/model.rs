//! The state of the Games page and the work behind its buttons. It lives as long as the app, so
//! a download carries on when the user leaves the page or closes the window.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::{Path, PathBuf};

use gpui::{App, AppContext as _, Context, Entity, Task};
use odyssey_common::ScreenId;
use odyssey_hub_common::config;
use semver::Version;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::archive::{self, LIMITS, Manifest};
use super::download;
use super::failure::{Failure, Reason};
use super::library::{self, Installed, rename_fs};
use super::list::{Build, Listed};
use crate::components::screen_picker::MonitorInfo;
use crate::ui_state::UiStateWriter;
use crate::workspace::WorkspaceHandle;
use crate::{paths, runtime};

#[derive(Debug)]
pub(crate) enum Catalog {
    Offline,
    NoDownload,
    Loading,
    Failed(Failure),
    Loaded(Vec<Listed>),
}

#[derive(Debug)]
pub(crate) enum Job {
    Downloading {
        received: u64,
        total: u64,
        cancel: CancellationToken,
    },
    Installing,
    Removing,
}

/// The job running for one game.
#[derive(Debug)]
pub(crate) struct Running {
    pub name: String,
    pub job: Job,
}

/// The operation a failure message names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Install,
    Update,
    Remove,
    Play,
}

/// A file the user picked that needs their confirmation before anything is unpacked.
#[derive(Debug)]
pub(crate) struct Pending {
    pub file_name: String,
    /// The result of matching the file's hash against the published list.
    pub verified: bool,
    pub manifest: Manifest,
    /// The installed version, when the file's is older.
    pub older_than: Option<Version>,
    /// The handle that was checked, so what gets installed is what was described.
    file: File,
}

/// The steps of adding a game from a file.
#[derive(Debug)]
pub(crate) enum FileStep {
    Idle,
    /// The file picker is open, or the picked file is being read.
    Checking,
    Confirm(Pending),
    Failed {
        file_name: String,
        failure: Failure,
    },
}

struct GamesHandle(Entity<Games>);

impl gpui::Global for GamesHandle {}

pub(crate) struct Games {
    root: Option<PathBuf>,
    /// The installed games, or `None` until the games folder has been read.
    pub installed: Option<Vec<Installed>>,
    pub catalog: Catalog,
    pub jobs: BTreeMap<String, Running>,
    pub failures: HashMap<String, (Action, Failure)>,
    pub file: FileStep,
    /// The screen chosen last for each game, by game id.
    screens: BTreeMap<String, ScreenId>,
    /// The names of the games that were started here and still run.
    playing: Vec<String>,
    listing: Option<Task<()>>,
}

fn joined<T>(result: Result<T, tokio::task::JoinError>) -> Result<T, Failure> {
    result.map_err(|error| Failure::new(Reason::Disk, error))
}

/// A downloaded zip file, deleted when this drops.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("Could not delete {}: {error}", self.0.display());
        }
    }
}

/// Downloads and installs one build. Returns `None` when the user cancels.
async fn download_and_install(
    root: PathBuf,
    id: String,
    version: Version,
    build: Build,
    progress: watch::Sender<u64>,
    cancel: CancellationToken,
) -> Result<Option<Installed>, Failure> {
    std::fs::create_dir_all(&root).map_err(|error| Failure::new(Reason::Disk, error))?;
    let temp = TempFile(library::work_path(&root, &id, library::ARCHIVE));
    tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(None),
        downloaded = download::archive(&build.url, build.size, &temp.0, progress) => downloaded?,
    }
    // The download can finish in the same moment the user cancels it.
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let installed = tokio::task::spawn_blocking(move || {
        let file = File::open(&temp.0).map_err(|error| Failure::new(Reason::Disk, error))?;
        let hash = library::sha256(&file)?;
        if hash != build.sha256 {
            return Err(Failure::new(
                Reason::Damaged,
                format!("expected sha256 {}, got {hash}", build.sha256),
            ));
        }
        library::install(&root, &id, &version, &file, LIMITS, &rename_fs)
    })
    .await;
    joined(installed)?.map(Some)
}

/// Reads a picked file's manifest and hash.
fn inspect(path: &Path) -> Result<(File, Manifest, String), Failure> {
    let file = File::open(path).map_err(|error| Failure::new(Reason::Unreadable, error))?;
    let manifest = archive::manifest(&file)?;
    if manifest.platform != archive::platform() {
        return Err(Failure::new(Reason::WrongPlatform, manifest.platform));
    }
    let hash = library::sha256(&file)?;
    Ok((file, manifest, hash))
}

impl Games {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let root = paths::games_dir();
        if let Some(root) = root.clone() {
            let scan = runtime::spawn_blocking(move || {
                library::recover(&root);
                library::scan(&root)
            });
            cx.spawn(async move |this, cx| {
                let installed = scan.await.unwrap_or_else(|error| {
                    tracing::error!("Could not read the installed games: {error}");
                    Vec::new()
                });
                let _ = this.update(cx, |this, cx| {
                    this.installed = Some(installed);
                    cx.notify();
                });
            })
            .detach();
        }
        let remembered =
            runtime::spawn(async { config::ui_state_async().await.into_value().game_screens });
        cx.spawn(async move |this, cx| {
            let Ok(remembered) = remembered.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // A choice made before the file loads wins over the saved one.
                for (game, screen) in remembered {
                    this.screens.entry(game).or_insert(screen);
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            installed: root.is_none().then(Vec::new),
            root,
            catalog: Catalog::Loading,
            jobs: BTreeMap::new(),
            failures: HashMap::new(),
            file: FileStep::Idle,
            listing: None,
            screens: BTreeMap::new(),
            playing: Vec::new(),
        }
    }

    /// The model, created on the first visit to the page.
    pub(crate) fn global<T>(cx: &mut Context<T>) -> Entity<Self> {
        if !cx.has_global::<GamesHandle>() {
            let games = cx.new(Self::new);
            cx.set_global(GamesHandle(games));
        }
        cx.global::<GamesHandle>().0.clone()
    }

    pub(crate) fn installed_game(&self, id: &str) -> Option<&Installed> {
        self.installed.as_ref()?.iter().find(|game| game.id == id)
    }

    pub(crate) fn listed(&self) -> &[Listed] {
        match &self.catalog {
            Catalog::Loaded(listed) => listed,
            _ => &[],
        }
    }

    pub(crate) fn load_list(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if odyssey_hub_server::policy::offline() {
            self.catalog = Catalog::Offline;
            return;
        }
        if !cfg!(feature = "games-download") {
            self.catalog = Catalog::NoDownload;
            return;
        }
        if !matches!(self.catalog, Catalog::Loaded(_)) {
            self.catalog = Catalog::Loading;
        }
        let fetch = runtime::spawn(download::list());
        self.listing = Some(cx.spawn(async move |this, cx| {
            let listed = joined(fetch.await).and_then(|listed| listed);
            let _ = this.update(cx, |this, cx| {
                this.catalog = match listed {
                    Ok(listed) => Catalog::Loaded(listed),
                    Err(failure) => Catalog::Failed(failure),
                };
                cx.notify();
            });
        }));
    }

    /// Shows game `id` as `running` until `work` ends, then gives the result to `done`.
    fn run_job<T: 'static>(
        &mut self,
        id: String,
        running: Running,
        work: JoinHandle<Result<T, Failure>>,
        done: impl FnOnce(&mut Self, String, Result<T, Failure>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.failures.remove(&id);
        self.jobs.insert(id.clone(), running);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = joined(work.await).and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.jobs.remove(&id);
                done(this, id, result);
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads the listed version of `id` and installs or updates it.
    pub(crate) fn install(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.jobs.contains_key(id) {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(game) = self.listed().iter().find(|game| game.id == id) else {
            return;
        };
        let Some(build) = game.build.clone() else {
            return;
        };
        let (name, version) = (game.name.clone(), game.version.clone());
        let id = id.to_owned();
        let action = if self.installed_game(&id).is_some() {
            Action::Update
        } else {
            Action::Install
        };
        let cancel = CancellationToken::new();
        let (progress, mut received) = watch::channel(0);
        let job = Job::Downloading {
            received: 0,
            total: build.size,
            cancel: cancel.clone(),
        };
        let work = runtime::spawn(download_and_install(
            root,
            id.clone(),
            version,
            build,
            progress,
            cancel.clone(),
        ));
        let done = move |this: &mut Self, id, result| match result {
            Ok(Some(game)) => this.store(game),
            Ok(None) => {}
            Err(failure) => {
                this.failures.insert(id, (action, failure));
            }
        };
        self.run_job(id.clone(), Running { name, job }, work, done, cx);
        cx.spawn(async move |this, cx| {
            while received.changed().await.is_ok() {
                let bytes = *received.borrow_and_update();
                let shown = this.update(cx, |this, cx| {
                    if let Some(running) = this.jobs.get_mut(&id)
                        && let Job::Downloading { received, .. } = &mut running.job
                    {
                        *received = bytes;
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
            // The sender is dropped when the download ends, and unpacking starts.
            if !cancel.is_cancelled() {
                let _ = this.update(cx, |this, cx| {
                    if let Some(running) = this.jobs.get_mut(&id) {
                        running.job = Job::Installing;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn cancel(&mut self, id: &str) {
        if let Some(Running {
            job: Job::Downloading { cancel, .. },
            ..
        }) = self.jobs.get(id)
        {
            cancel.cancel();
        }
    }

    fn store(&mut self, game: Installed) {
        self.failures.remove(&game.id);
        let installed = self.installed.get_or_insert_default();
        installed.retain(|old| old.id != game.id);
        installed.push(game);
        installed.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub(crate) fn remove(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.jobs.contains_key(id) {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(name) = self.installed_game(id).map(|game| game.name.clone()) else {
            return;
        };
        let id = id.to_owned();
        let running = Running {
            name,
            job: Job::Removing,
        };
        let game = id.clone();
        let work = runtime::spawn_blocking(move || library::remove(&root, &game));
        let done = |this: &mut Self, id, result| match result {
            Ok(()) => {
                if let Some(installed) = &mut this.installed {
                    installed.retain(|game| game.id != id);
                }
                // The game may have crashed while its files were being removed.
                this.failures.remove(&id);
            }
            Err(failure) => {
                this.failures.insert(id, (Action::Remove, failure));
            }
        };
        self.run_job(id, running, work, done, cx);
    }

    /// The screen `game` starts on: the one chosen for it last if it is still calibrated, or else
    /// the first calibrated one.
    pub(crate) fn screen_for(&self, game: &str, calibrated: &[ScreenId]) -> Option<ScreenId> {
        self.screens
            .get(game)
            .filter(|screen| calibrated.contains(screen))
            .or(calibrated.first())
            .copied()
    }

    pub(crate) fn choose_screen(&mut self, game: &str, screen: ScreenId, cx: &mut Context<Self>) {
        self.screens.insert(game.to_owned(), screen);
        let game = game.to_owned();
        let save = cx.global::<UiStateWriter>().update(move |state| {
            state.game_screens.insert(game, screen);
        });
        cx.spawn(async move |_, _| {
            if let Err(error) = save.await {
                tracing::warn!("Failed to save UI state: {error:?}");
            }
        })
        .detach();
        cx.notify();
    }

    /// The arguments that tell `game` which screen to use and which display to open on.
    fn launch_arguments(&self, game: &str, cx: &Context<Self>) -> Vec<String> {
        let workspace = cx.global::<WorkspaceHandle>().0.read(cx);
        let Some(screen) = self.screen_for(game, &workspace.saved_calibration_ids) else {
            return Vec::new();
        };
        let display = workspace.display_of_screen(screen, cx);
        screen_arguments(screen, display.map(|(_, display)| display))
    }

    /// The game that was started last and still runs.
    pub(crate) fn playing(cx: &App) -> Option<String> {
        let games = &cx.try_global::<GamesHandle>()?.0;
        games.read(cx).playing.last().cloned()
    }

    pub(crate) fn play(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(game) = self.installed_game(id).cloned() else {
            return;
        };
        self.failures.remove(id);
        match library::launch(&game, &self.launch_arguments(id, cx)) {
            Ok(crash) => {
                self.playing.push(game.name.clone());
                cx.spawn(async move |this, cx| {
                    let ended = crash.await;
                    let _ = this.update(cx, |this, cx| {
                        let playing = this.playing.iter().position(|name| *name == game.name);
                        playing.map(|index| this.playing.remove(index));
                        // A game removed or updated since it started can fail for lack of its
                        // old files, which is no fault of the installed one.
                        if let Ok(status) = ended
                            && this.installed_game(&game.id) == Some(&game)
                        {
                            let failure = Failure::new(Reason::Crashed, status);
                            this.failures.insert(game.id, (Action::Play, failure));
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Err(failure) => {
                self.failures.insert(game.id, (Action::Play, failure));
            }
        }
        cx.notify();
    }

    /// Whether the last file is done with and the installed games are known, which the next one is
    /// compared with.
    pub(crate) const fn can_add_file(&self) -> bool {
        self.installed.is_some() && !matches!(self.file, FileStep::Checking | FileStep::Confirm(_))
    }

    /// Asks for a game's zip file and installs it, after confirmation if the list can't vouch
    /// for it.
    pub(crate) fn add_from_file(&mut self, cx: &mut Context<Self>) {
        if !self.can_add_file() {
            return;
        }
        self.file = FileStep::Checking;
        cx.notify();
        let dialog = runtime::spawn(async {
            rfd::AsyncFileDialog::new()
                .add_filter("Zip archive", &["zip"])
                .pick_file()
                .await
                .map(|file| file.path().to_path_buf())
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some(path)) = dialog.await else {
                let _ = this.update(cx, |this, cx| {
                    this.file = FileStep::Idle;
                    cx.notify();
                });
                return;
            };
            let file_name = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            let inspected = runtime::spawn_blocking(move || inspect(&path));
            let inspected = joined(inspected.await).and_then(|result| result);
            let _ = this.update(cx, |this, cx| this.checked(file_name, inspected, cx));
        })
        .detach();
    }

    fn checked(
        &mut self,
        file_name: String,
        inspected: Result<(File, Manifest, String), Failure>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let (file, manifest, hash) = match inspected {
            Ok(inspected) => inspected,
            Err(failure) => {
                self.file = FileStep::Failed { file_name, failure };
                return;
            }
        };
        let listed = self.listed().iter().find(|game| {
            game.build
                .as_ref()
                .is_some_and(|build| build.sha256 == hash)
        });
        if let Some(game) = listed
            && (game.id != manifest.id || game.version != manifest.version)
        {
            let failure = Failure::new(Reason::WrongGame, "the file disagrees with the list");
            self.file = FileStep::Failed { file_name, failure };
            return;
        }
        let verified = listed.is_some();
        let older_than = self
            .installed_game(&manifest.id)
            .filter(|game| manifest.version.cmp_precedence(&game.version).is_lt())
            .map(|game| game.version.clone());
        let pending = Pending {
            file_name,
            verified,
            manifest,
            older_than,
            file,
        };
        if pending.verified && pending.older_than.is_none() {
            self.install_file(pending, cx);
        } else {
            self.file = FileStep::Confirm(pending);
        }
    }

    pub(crate) fn confirm_file(&mut self, cx: &mut Context<Self>) {
        match std::mem::replace(&mut self.file, FileStep::Idle) {
            FileStep::Confirm(pending) => self.install_file(pending, cx),
            other => self.file = other,
        }
    }

    /// Closes the confirmation or the failure message.
    pub(crate) fn dismiss_file(&mut self, cx: &mut Context<Self>) {
        self.file = FileStep::Idle;
        cx.notify();
    }

    fn install_file(&mut self, pending: Pending, cx: &mut Context<Self>) {
        cx.notify();
        let Pending {
            file_name,
            manifest,
            file,
            ..
        } = pending;
        let id = manifest.id;
        let root = match &self.root {
            Some(root) if !self.jobs.contains_key(&id) => root.clone(),
            root => {
                let failure = if root.is_some() {
                    Failure::new(Reason::Busy, "a job for this game is running")
                } else {
                    Failure::new(Reason::Disk, "there is no app data folder")
                };
                self.file = FileStep::Failed { file_name, failure };
                return;
            }
        };
        self.file = FileStep::Idle;
        let running = Running {
            name: manifest.name,
            job: Job::Installing,
        };
        let (game, version) = (id.clone(), manifest.version);
        let work = runtime::spawn_blocking(move || {
            library::install(&root, &game, &version, &file, LIMITS, &rename_fs)
        });
        let done = |this: &mut Self, _, result| match result {
            Ok(game) => this.store(game),
            Err(failure) => this.file = FileStep::Failed { file_name, failure },
        };
        self.run_job(id, running, work, done, cx);
    }
}

fn screen_arguments(screen: ScreenId, display: Option<&MonitorInfo>) -> Vec<String> {
    let mut arguments = vec!["--odyssey-screen".to_owned(), screen.get().to_string()];
    if let Some(name) = display.and_then(|display| display.os_name.clone()) {
        arguments.extend(["--odyssey-display".to_owned(), name]);
    }
    arguments
}

#[cfg(test)]
mod tests {
    use gpui::DisplayId;
    use odyssey_hub_common::config::MonitorKey;

    use super::*;
    use crate::workspace::linked_display;

    #[test]
    fn each_screen_names_its_own_display_among_displays_of_equal_bounds() {
        let monitor = |id, port: &str| MonitorInfo {
            id: DisplayId::new(id),
            key: MonitorKey {
                name: None,
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            physical: None,
            primary: false,
            os_name: Some(port.into()),
            identity: None,
            device_path: None,
        };
        let monitors = [monitor(1, "DP-1"), monitor(2, "DP-2")];
        let links = HashMap::from([(DisplayId::new(1), 0.into()), (DisplayId::new(2), 1.into())]);
        for (screen, port) in [(0, Some("DP-1")), (1, Some("DP-2")), (2, None)] {
            let screen = ScreenId::new(screen);
            let display = linked_display(&monitors, &links, screen).map(|(_, display)| display);
            let mut expected = vec!["--odyssey-screen".to_owned(), screen.get().to_string()];
            if let Some(port) = port {
                expected.extend(["--odyssey-display".to_owned(), port.to_owned()]);
            }
            assert_eq!(screen_arguments(screen, display), expected);
        }
    }

    #[gpui::test]
    fn a_failed_job_ends_and_says_why(cx: &mut gpui::TestAppContext) {
        crate::test_app::start(cx);
        let games = cx.new(|_| Games {
            root: None,
            installed: Some(Vec::new()),
            catalog: Catalog::Loading,
            jobs: BTreeMap::new(),
            failures: HashMap::new(),
            file: FileStep::Idle,
            screens: BTreeMap::new(),
            playing: Vec::new(),
            listing: None,
        });
        let failed = runtime::spawn(async { Err(Failure::new(Reason::InUse, "it is open")) });
        let panicked = runtime::spawn(async { panic!("a bug in the job") });
        for (work, reason) in [(failed, Reason::InUse), (panicked, Reason::Disk)] {
            games.update(cx, |games, cx| {
                let running = Running {
                    name: "Game".to_owned(),
                    job: Job::Removing,
                };
                let done = |games: &mut Games, id, result: Result<(), Failure>| {
                    let failure = result.expect_err("the job failed");
                    games.failures.insert(id, (Action::Remove, failure));
                };
                games.run_job("game".to_owned(), running, work, done, cx);
                assert_eq!(games.jobs.len(), 1);
                assert_eq!(games.failures.len(), 0);
            });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while games.read_with(cx, |games, _| games.jobs.len() == 1) {
                assert!(std::time::Instant::now() < deadline, "the job never ended");
                std::thread::sleep(std::time::Duration::from_millis(5));
                cx.run_until_parked();
            }
            games.read_with(cx, |games, _| {
                assert_eq!(games.failures["game"].1.reason, reason);
            });
        }
    }
}
