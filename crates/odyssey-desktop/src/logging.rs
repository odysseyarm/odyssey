//! The app's log: the terminal, and a file in the per-user log folder that a user can
//! send when something goes wrong. The same on every platform.
//!
//! `latest.log` is this run's log. The run before it is kept as `previous.log`, since
//! a problem is often looked at after the app was restarted. Opening the app while it is
//! already running adds to the running log instead. A log that gets too long becomes
//! `previous.log` while the app runs. The folder and files are owner-only on Unix: a log can
//! name devices and screens.

use std::fs::{self, File, TryLockError};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;
use tracing_subscriber::{EnvFilter, fmt};

use crate::paths;

const LATEST: &str = "latest.log";
const PREVIOUS: &str = "previous.log";
/// Locked for as long as the app runs, so a second one can tell that the log is in use. The
/// log itself can't be locked: on Windows nobody could then read it.
const LOCK: &str = "log.lock";

/// The size at which a log is full. Zipped, two of them fit in an email.
const MAX_SIZE: u64 = 10 * 1024 * 1024;

struct LogFile {
    dir: PathBuf,
    current: Mutex<Current>,
    _lock: File,
}

struct Current {
    file: File,
    size: u64,
}

impl Current {
    /// Opens `latest.log` in `dir`. A new one starts with what the app and the system are, since
    /// that is the first thing to know about a problem.
    fn open(dir: &Path) -> io::Result<Self> {
        // Append, because a second app writes to the same file.
        let mut file = private_file().open(dir.join(LATEST))?;
        if file.metadata()?.len() == 0 {
            writeln!(file, "{}", about())?;
        }
        let size = file.metadata()?.len();
        Ok(Self { file, size })
    }
}

impl LogFile {
    fn write(&self, line: &[u8], max_size: u64) -> io::Result<usize> {
        let mut current = self.current.lock();
        if current.size >= max_size {
            // If it can't be moved, the log goes on in the same file until this much more is in it.
            current.size = 0;
            if keep_as_previous(&self.dir).is_ok() {
                *current = Current::open(&self.dir)?;
            }
        }
        let written = current.file.write(line)?;
        current.size += written as u64;
        Ok(written)
    }
}

impl io::Write for &LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        LogFile::write(self, buf, MAX_SIZE)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = &'a Self;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

/// The app's version and the system it runs on.
pub(crate) fn about() -> String {
    format!(
        "Odyssey {} on {} ({})",
        env!("ODYSSEY_BUILD_VERSION"),
        system().unwrap_or_else(|| std::env::consts::OS.to_owned()),
        std::env::consts::ARCH
    )
}

/// The name and version of the system, if it tells.
fn system() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let release = fs::read_to_string("/etc/os-release").ok()?;
        let name = release
            .lines()
            .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
        Some(name.trim_matches('"').to_owned())
    }
    #[cfg(windows)]
    {
        // The registry calls Windows 11 "Windows 10" too, so only the build tells them apart.
        let version = windows_registry::LOCAL_MACHINE
            .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .ok()?;
        let build = version.get_string("CurrentBuild").ok()?;
        let update = version.get_u32("UBR").ok()?;
        Some(format!("Windows build {build}.{update}"))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    None
}

/// The logs that there are, the older one first.
pub(crate) fn files() -> Vec<PathBuf> {
    let Some(dir) = paths::log_dir() else {
        return Vec::new();
    };
    [PREVIOUS, LATEST]
        .map(|name| dir.join(name))
        .into_iter()
        .filter(|path| path.exists())
        .collect()
}

/// Starts logging to the terminal and, when its folder can be made, to `latest.log`.
/// A missing or read-only log folder must not stop the app, so it only costs the file.
#[expect(
    clippy::print_stderr,
    reason = "the logger is not running yet, so stderr is the only place to say the log file failed"
)]
pub(crate) fn init() {
    let file = paths::log_dir().and_then(|dir| match open_log_file(&dir) {
        Ok(file) => Some(file),
        Err(e) => {
            eprintln!(
                "odyssey-desktop: could not open a log file in {}: {e}",
                dir.display()
            );
            None
        }
    });
    tracing_subscriber::registry()
        .with(EnvFilter::from_default_env().add_directive(tracing::Level::INFO.into()))
        .with(fmt::layer().compact())
        .with(file.map(|file| fmt::layer().with_ansi(false).with_writer(file)))
        .init();
    log_panics();
}

/// Writes panics to the log as well. The Windows app has no terminal, so a panic that ends
/// only one task would otherwise leave no trace.
fn log_panics() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!("{panic}");
        print(panic);
    }));
}

/// Makes `dir` and opens `latest.log` in it. The last run's log moves to `previous.log`
/// first, unless that run is still going.
fn open_log_file(dir: &Path) -> io::Result<LogFile> {
    let mut folder = fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        folder.mode(0o700)
    };
    folder.create(dir)?;

    // Windows refuses to lock a file that is open only for appending.
    let lock = private_file().read(true).open(dir.join(LOCK))?;
    // Where files can't be locked, every start counts as the only one.
    let in_use = matches!(lock.try_lock(), Err(TryLockError::WouldBlock));
    if !in_use && dir.join(LATEST).exists() {
        let _ = keep_as_previous(dir);
    }
    Ok(LogFile {
        dir: dir.to_owned(),
        current: Mutex::new(Current::open(dir)?),
        _lock: lock,
    })
}

fn keep_as_previous(dir: &Path) -> io::Result<()> {
    // A rename over an existing file replaces it on every platform the app ships on.
    fs::rename(dir.join(LATEST), dir.join(PREVIOUS))
}

/// Options for a file that is made if it doesn't exist, appended to, and private to the user.
fn private_file() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    };
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log's lines, after the first one, which every log has.
    fn lines(path: PathBuf) -> Vec<String> {
        let log = fs::read_to_string(path).unwrap();
        let mut lines = log.lines().map(str::to_owned);
        assert_eq!(lines.next(), Some(about()));
        lines.collect()
    }

    fn write(mut log: &LogFile, line: &str) {
        writeln!(log, "{line}").unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("odyssey-logging-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_last_run_is_kept_beside_the_current_one() {
        let dir = scratch("rotate");
        write(&open_log_file(&dir).unwrap(), "first run");
        write(&open_log_file(&dir).unwrap(), "second run");
        assert_eq!(lines(dir.join(LATEST)), ["second run"]);
        assert_eq!(lines(dir.join(PREVIOUS)), ["first run"]);
        // Only two runs are kept: a third replaces the oldest.
        write(&open_log_file(&dir).unwrap(), "third run");
        assert_eq!(lines(dir.join(PREVIOUS)), ["second run"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_app_adds_to_the_log_of_the_running_one() {
        let dir = scratch("second");
        write(&open_log_file(&dir).unwrap(), "earlier run");
        let running = open_log_file(&dir).unwrap();
        write(&running, "running");
        for _ in 0..2 {
            write(&open_log_file(&dir).unwrap(), "second app");
        }
        write(&running, "still running");
        assert_eq!(
            lines(dir.join(LATEST)),
            ["running", "second app", "second app", "still running"]
        );
        assert_eq!(lines(dir.join(PREVIOUS)), ["earlier run"]);
        drop(running);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_log_makes_room_for_the_newest_lines() {
        let dir = scratch("full");
        let log = open_log_file(&dir).unwrap();
        let max_size = about().len() as u64 + 10;
        for line in ["line 1\n", "line 2\n", "line 3\n", "line 4\n", "line 5\n"] {
            log.write(line.as_bytes(), max_size).unwrap();
        }
        assert_eq!(lines(dir.join(PREVIOUS)), ["line 3", "line 4"]);
        assert_eq!(lines(dir.join(LATEST)), ["line 5"]);
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("private");
        drop(open_log_file(&dir).unwrap());
        drop(open_log_file(&dir).unwrap());
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(LATEST)), 0o600);
        assert_eq!(mode(&dir.join(PREVIOUS)), 0o600);
        assert_eq!(mode(&dir.join(LOCK)), 0o600);
        fs::remove_dir_all(dir).unwrap();
    }
}
