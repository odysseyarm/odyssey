//! The app's log: the terminal, and a file in the per-user log folder that a user can
//! send when something goes wrong. The same on every platform.
//!
//! `latest.log` is this run's log. The run before it is kept as `previous.log`, since
//! a problem is often looked at after the app was restarted. Opening the app while it is
//! already running adds to the running log instead. The folder and files are owner-only
//! on Unix: a log can name devices and screens.

use std::fs::{self, File, TryLockError};
use std::io;
use std::path::Path;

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

struct LogFile {
    file: File,
    _lock: File,
}

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = &'a File;

    fn make_writer(&'a self) -> Self::Writer {
        &self.file
    }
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

    // Append, because a second app writes to the same file.
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600)
    };
    // Windows refuses to lock a file that is open only for appending.
    let lock = options.clone().read(true).open(dir.join(LOCK))?;
    // Where files can't be locked, every start counts as the only one.
    let in_use = matches!(lock.try_lock(), Err(TryLockError::WouldBlock));
    let latest = dir.join(LATEST);
    if !in_use && latest.exists() {
        // A rename over an existing file replaces it on every platform the app ships on.
        let _ = fs::rename(&latest, dir.join(PREVIOUS));
    }
    Ok(LogFile {
        file: options.open(latest)?,
        _lock: lock,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("odyssey-logging-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_last_run_is_kept_beside_the_current_one() {
        let dir = scratch("rotate");
        writeln!(open_log_file(&dir).unwrap().file, "first run").unwrap();
        writeln!(open_log_file(&dir).unwrap().file, "second run").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(LATEST)).unwrap(),
            "second run\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join(PREVIOUS)).unwrap(),
            "first run\n"
        );
        // Only two runs are kept: a third replaces the oldest.
        writeln!(open_log_file(&dir).unwrap().file, "third run").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(PREVIOUS)).unwrap(),
            "second run\n"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_second_app_adds_to_the_log_of_the_running_one() {
        let dir = scratch("second");
        writeln!(open_log_file(&dir).unwrap().file, "earlier run").unwrap();
        let mut running = open_log_file(&dir).unwrap();
        writeln!(running.file, "running").unwrap();
        for _ in 0..2 {
            writeln!(open_log_file(&dir).unwrap().file, "second app").unwrap();
        }
        writeln!(running.file, "still running").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(LATEST)).unwrap(),
            "running\nsecond app\nsecond app\nstill running\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join(PREVIOUS)).unwrap(),
            "earlier run\n"
        );
        drop(running);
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
