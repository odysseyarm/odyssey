//! The installed games: one folder per game, named by its id.
//!
//! Work in progress sits beside them under names that start with a dot, which no id can.

use std::fs::File;
use std::io::{self, Read as _, Seek as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use semver::Version;
use sha2::{Digest as _, Sha256};
use tokio::sync::oneshot;

use super::archive::{self, Limits, MANIFEST, Manifest};
use super::failure::{Failure, Reason};

/// Suffixes of a game's folder while it is unpacked, while its replacement is swapped in, and
/// while it is deleted.
const STAGING: &str = "new";
const BACKUP: &str = "old";
const REMOVED: &str = "removed";
/// Suffix of a download in progress.
pub(super) const ARCHIVE: &str = "zip";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Installed {
    pub id: String,
    pub name: String,
    pub version: Version,
    dir: PathBuf,
    program: PathBuf,
}

/// A folder rename. It is a parameter so tests can stand in for a running game that Windows will
/// not let go of.
pub(super) type Rename<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

pub(super) fn rename_fs(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

pub(super) fn work_path(root: &Path, id: &str, kind: &str) -> PathBuf {
    root.join(format!(".{id}.{kind}"))
}

fn disk(error: impl std::fmt::Display) -> Failure {
    Failure::new(Reason::Disk, error)
}

/// Turns a refused move into `InUse` on Windows, which does not move a folder that a running
/// program uses.
fn move_error(error: &io::Error) -> Failure {
    let in_use = cfg!(windows)
        && (error.kind() == io::ErrorKind::PermissionDenied
            || matches!(error.raw_os_error(), Some(32 | 33)));
    let reason = if in_use { Reason::InUse } else { Reason::Disk };
    Failure::new(reason, error)
}

fn remove_dir_if_present(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// The lowercase hex SHA-256 of the whole file.
pub(super) fn sha256(mut file: &File) -> Result<String, Failure> {
    let unreadable = |error| Failure::new(Reason::Unreadable, error);
    file.rewind().map_err(unreadable)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer).map_err(unreadable)? {
            0 => return Ok(hex::encode(hash.finalize())),
            read => hash.update(&buffer[..read]),
        }
    }
}

/// The game installed under `id`, if its folder holds a working one.
pub(super) fn find(root: &Path, id: &str) -> Option<Installed> {
    if !archive::valid_id(id) {
        return None;
    }
    let dir = root.join(id);
    let manifest = archive::read_capped_manifest(File::open(dir.join(MANIFEST)).ok()?).ok()?;
    if manifest.id != id || !has_program(&dir, &manifest) {
        return None;
    }
    Some(Installed {
        id: manifest.id,
        name: manifest.name,
        version: manifest.version,
        program: manifest.program,
        dir,
    })
}

fn has_program(dir: &Path, manifest: &Manifest) -> bool {
    std::fs::symlink_metadata(dir.join(&manifest.program)).is_ok_and(|meta| meta.is_file())
}

/// Every installed game, by name.
pub(super) fn scan(root: &Path) -> Vec<Installed> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut games: Vec<Installed> = entries
        .flatten()
        .filter_map(|entry| find(root, entry.file_name().to_str()?))
        .collect();
    games.sort_by(|a, b| a.name.cmp(&b.name));
    games
}

/// Cleans up after an install or removal that the app did not finish. Nothing may be installing
/// or removing while this runs.
pub(super) fn recover(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some((id, kind)) = name
            .to_str()
            .and_then(|name| name.strip_prefix('.')?.split_once('.'))
        else {
            continue;
        };
        if !archive::valid_id(id) {
            continue;
        }
        let path = entry.path();
        let dest = root.join(id);
        let cleaned = match kind {
            // The app stopped between moving the old version aside and moving the new one in.
            BACKUP if !dest.exists() => std::fs::rename(&path, &dest),
            BACKUP | STAGING | REMOVED => remove_dir_if_present(&path),
            ARCHIVE => std::fs::remove_file(&path),
            _ => continue,
        };
        if let Err(error) = cleaned {
            tracing::warn!("Could not clean up {}: {error}", path.display());
        }
    }
}

/// Unpacks `file`, checks that it holds `id` at `version` for this computer, and swaps it in.
/// The previous version stays in place unless all of that works.
pub(super) fn install(
    root: &Path,
    id: &str,
    version: &Version,
    file: &File,
    limits: Limits,
    rename: Rename<'_>,
) -> Result<Installed, Failure> {
    let staging = work_path(root, id, STAGING);
    remove_dir_if_present(&staging).map_err(disk)?;
    std::fs::create_dir_all(root).map_err(disk)?;
    std::fs::create_dir(&staging).map_err(disk)?;
    let installed =
        stage(&staging, id, version, file, limits).and_then(|()| swap(root, id, &staging, rename));
    if installed.is_err()
        && let Err(error) = remove_dir_if_present(&staging)
    {
        tracing::warn!("Could not clean up the unfinished install: {error}");
    }
    installed?;
    find(root, id).ok_or_else(|| disk("the installed game can't be read back"))
}

fn stage(
    staging: &Path,
    id: &str,
    version: &Version,
    file: &File,
    limits: Limits,
) -> Result<(), Failure> {
    archive::unpack(file, staging, limits)?;
    let unpacked =
        File::open(staging.join(MANIFEST)).map_err(|error| Failure::new(Reason::Invalid, error))?;
    let manifest = archive::read_capped_manifest(unpacked)?;
    if manifest.id != id || manifest.version != *version {
        return Err(Failure::new(
            Reason::WrongGame,
            format!(
                "expected {id} {version}, got {} {}",
                manifest.id, manifest.version
            ),
        ));
    }
    if manifest.platform != archive::platform() {
        return Err(Failure::new(Reason::WrongPlatform, manifest.platform));
    }
    if !has_program(staging, &manifest) {
        return Err(Failure::new(
            Reason::Invalid,
            format!("{} is not in the zip file", manifest.program.display()),
        ));
    }
    Ok(())
}

fn swap(root: &Path, id: &str, staging: &Path, rename: Rename<'_>) -> Result<(), Failure> {
    let dest = root.join(id);
    let backup = work_path(root, id, BACKUP);
    let replacing = dest.try_exists().map_err(disk)?;
    if replacing {
        remove_dir_if_present(&backup).map_err(disk)?;
        rename(&dest, &backup).map_err(|error| move_error(&error))?;
    }
    if let Err(error) = rename(staging, &dest) {
        if replacing && let Err(rollback) = rename(&backup, &dest) {
            tracing::error!(
                "Could not put the previous version back from {}: {rollback}",
                backup.display()
            );
        }
        return Err(move_error(&error));
    }
    if replacing && let Err(error) = remove_dir_if_present(&backup) {
        tracing::warn!("Could not delete the previous version: {error}");
    }
    Ok(())
}

pub(super) fn remove(root: &Path, id: &str) -> Result<(), Failure> {
    let removed = work_path(root, id, REMOVED);
    remove_dir_if_present(&removed).map_err(disk)?;
    // Moving first means a running game is refused whole instead of being half deleted.
    std::fs::rename(root.join(id), &removed).map_err(|error| move_error(&error))?;
    if let Err(error) = remove_dir_if_present(&removed) {
        tracing::warn!("Could not delete all of {}: {error}", removed.display());
    }
    Ok(())
}

/// Starts the game in its own folder with `arguments` and does not wait for it. A package can set
/// `ODYSSEY_GAME_RUNNER` to a program that runs the game in an environment it needs.
///
/// The receiver yields the exit status if the game crashes, and closes without one otherwise.
pub(super) fn launch(
    game: &Installed,
    arguments: &[String],
) -> Result<oneshot::Receiver<ExitStatus>, Failure> {
    let program = game.dir.join(&game.program);
    let mut command = match std::env::var_os("ODYSSEY_GAME_RUNNER") {
        Some(runner) => {
            let mut command = Command::new(runner);
            command.arg(program);
            command
        }
        None => Command::new(program),
    };
    command
        .args(arguments)
        .current_dir(&game.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A Ctrl+C in the terminal that started Odyssey must not reach the game.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .map_err(|error| Failure::new(Reason::NoStart, error))?;
    let (report, crash) = oneshot::channel();
    // Reaps the game when it exits, so it does not stay a zombie on Unix.
    let name = game.name.clone();
    std::thread::spawn(move || match child.wait() {
        Ok(status) if !status.success() => {
            tracing::warn!("{name} ended with {status}");
            if crashed(status) {
                // The receiver is gone only when the app is quitting.
                let _ = report.send(status);
            }
        }
        Ok(_) => {}
        Err(error) => tracing::warn!("Could not wait for {name}: {error}"),
    });
    Ok(crash)
}

/// Tells a crash from a normal exit and, on Unix, from a game the user ended with SIGINT or
/// SIGTERM.
fn crashed(status: ExitStatus) -> bool {
    #[cfg(unix)]
    {
        const SIGINT: i32 = 2;
        const SIGTERM: i32 = 15;
        if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
            return !matches!(signal, SIGINT | SIGTERM);
        }
        // A game runner such as bwrap exits with 128 + the signal that ended the game.
        if let Some(code) = status.code()
            && matches!(code - 128, SIGINT | SIGTERM)
        {
            return false;
        }
    }
    !status.success()
}

#[cfg(test)]
pub(super) mod tests;
