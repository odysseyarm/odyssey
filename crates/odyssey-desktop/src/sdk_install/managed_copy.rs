//! The SDK copy this app downloaded: putting a finished download in place, removing it, and
//! finishing at the next start what a loaded library blocked.

use std::io;
use std::path::{Path, PathBuf};

use super::locations::{DIR_NAME, managed_dir};

/// How a removal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Removal {
    Removed,
    /// The running copy is in use and stays intact. It is deleted the next time
    /// the app starts, by [`finish_pending`].
    AfterRestart,
}

/// Only a refused move of the running copy can be deferred. Other failures must
/// reach the caller rather than being presented as a successful installation.
pub(super) enum Swap {
    Ready,
    AfterRestart,
}

enum MoveAside {
    Missing,
    Moved(PathBuf),
    InUse(io::Error),
}

/// Renames a directory. It is a parameter so tests can stand in for a mapped
/// library that Windows will not let go of.
type Rename<'a> = &'a dyn Fn(&Path, &Path) -> io::Result<()>;

pub(super) fn rename_fs(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

fn sibling(dir: &Path, suffix: &str) -> PathBuf {
    dir.with_file_name(format!("{DIR_NAME}.{suffix}"))
}

/// Where a finished download waits when the copy it replaces is in use.
pub(super) fn staging_dir(dir: &Path) -> PathBuf {
    sibling(dir, "new")
}

/// Written into a staged copy once it is complete, so a download interrupted
/// halfway is never swapped in.
pub(super) const STAGED_OK: &str = ".staged";

fn removal_marker(dir: &Path) -> PathBuf {
    sibling(dir, "remove")
}

/// Whether the app's data folder holds any copy of the SDK.
///
/// Staged downloads and cleanup remnants count, so the UI's removal action stays available
/// even when no library has reached its final location.
pub(crate) fn has_managed_copy() -> bool {
    managed_dir().is_some_and(|dir| {
        dir.exists()
            || staging_dir(&dir).exists()
            || sibling(&dir, "old").exists()
            || removal_marker(&dir).exists()
    })
}

pub(super) fn remove_dir_if_present(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn remove_file_if_present(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Invalidates an earlier completed download before deleting any of its files.
/// If cleanup fails halfway, startup must not activate that incomplete copy.
#[cfg(any(feature = "sdk-download", test))]
pub(super) fn prepare_staging(dir: &Path) -> io::Result<PathBuf> {
    let staging = staging_dir(dir);
    match std::fs::symlink_metadata(&staging) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            remove_file_if_present(&staging.join(STAGED_OK))?;
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    remove_dir_if_present(&staging)?;
    if let Some(parent) = staging.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Unlike create_dir_all, this refuses to reuse a directory or symlink that
    // appeared after cleanup.
    std::fs::create_dir(&staging)?;
    Ok(staging)
}

/// Moves the entire copy or leaves it untouched. A failure cleaning an older
/// backup is not evidence that the running library is locked.
fn move_aside(dir: &Path, rename: Rename<'_>) -> io::Result<MoveAside> {
    if !dir.try_exists()? {
        return Ok(MoveAside::Missing);
    }
    let old = sibling(dir, "old");
    remove_dir_if_present(&old)?;
    match rename(dir, &old) {
        Ok(()) => Ok(MoveAside::Moved(old)),
        // Windows sharing/lock violations are not mapped to PermissionDenied
        // by std, but also mean the mapped copy must wait for a restart.
        Err(e)
            if e.kind() == io::ErrorKind::PermissionDenied
                || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))) =>
        {
            Ok(MoveAside::InUse(e))
        }
        Err(e) => Err(e),
    }
}

/// Puts the finished copy in place, restoring the old one on failure. If even
/// rollback fails, retain the backup and report both failures and its location.
pub(super) fn swap_in(staging: &Path, dest: &Path, rename: Rename<'_>) -> io::Result<Swap> {
    // Startup acts on a pending removal before any download can run, so reaching
    // this point means the download supersedes that earlier removal request.
    remove_file_if_present(&removal_marker(dest))?;
    let old = match move_aside(dest, rename)? {
        MoveAside::Missing => None,
        MoveAside::Moved(old) => Some(old),
        MoveAside::InUse(e) => {
            tracing::info!(
                "Could not move the Orbbec SDK in {}; the update waits for a restart: {e}",
                dest.display()
            );
            return Ok(Swap::AfterRestart);
        }
    };
    if let Err(e) = rename(staging, dest) {
        if let Some(old) = &old
            && let Err(rollback) = rename(old, dest)
        {
            return Err(io::Error::other(format!(
                "Could not install the camera software: {e}. Could not restore the previous copy from {}: {rollback}",
                old.display()
            )));
        }
        return Err(e);
    }
    if let Err(e) = remove_file_if_present(&dest.join(STAGED_OK)) {
        tracing::warn!("Could not clean the installed SDK's staging marker: {e}");
    }
    if let Some(old) = old
        && let Err(e) = remove_dir_if_present(&old)
    {
        tracing::warn!(
            "Could not clean the previous Orbbec SDK in {}: {e}",
            old.display()
        );
    }
    Ok(Swap::Ready)
}

fn remove_at_with(dir: &Path, rename: Rename<'_>) -> io::Result<Removal> {
    let marker = removal_marker(dir);
    let staging = staging_dir(dir);
    let old = sibling(dir, "old");
    if !dir.try_exists()? && !staging.try_exists()? && !old.try_exists()? {
        remove_file_if_present(&marker)?;
        return Ok(Removal::Removed);
    }
    // Persist the intent before cleanup. In particular, a failed cleanup must
    // never leave a finished staged download free to reinstall at the next start.
    match std::fs::File::create_new(&marker) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && marker.is_file() => {}
        Err(e) => return Err(e),
    }
    remove_dir_if_present(&staging)?;
    match move_aside(dir, rename)? {
        MoveAside::Missing => remove_dir_if_present(&old)?,
        MoveAside::Moved(old) => remove_dir_if_present(&old)?,
        MoveAside::InUse(e) => {
            tracing::info!(
                "Could not move the Orbbec SDK in {}; removal waits for a restart: {e}",
                dir.display()
            );
            return Ok(Removal::AfterRestart);
        }
    }
    remove_file_if_present(&marker)?;
    Ok(Removal::Removed)
}

/// Deletes the downloaded copy, or arranges for it to be deleted at the next
/// start when it is in use.
pub(crate) fn remove_managed_copy() -> io::Result<Removal> {
    match managed_dir() {
        Some(dir) => remove_at_with(&dir, &rename_fs),
        None => Ok(Removal::Removed),
    }
}

/// Whether a removal is waiting for the next start.
pub(crate) fn removal_pending() -> bool {
    managed_dir().is_some_and(|dir| removal_marker(&dir).exists())
}

/// Whether a downloaded replacement is waiting for the next start.
pub(crate) fn update_pending() -> bool {
    managed_dir().is_some_and(|dir| staging_dir(&dir).join(STAGED_OK).is_file())
}

fn finish_pending_at(dir: &Path, rename: Rename<'_>) {
    // A removal asked for after a download wins over it.
    if removal_marker(dir).exists() {
        if let Err(e) = remove_at_with(dir, rename) {
            tracing::warn!("Could not finish removing the downloaded Orbbec SDK: {e}");
        }
        return;
    }
    let staging = staging_dir(dir);
    if staging.join(STAGED_OK).is_file() {
        match swap_in(&staging, dir, rename) {
            Ok(Swap::Ready) => {}
            Ok(Swap::AfterRestart) => tracing::warn!(
                "The downloaded Orbbec SDK is still in use; its update remains pending"
            ),
            Err(e) => {
                tracing::warn!("Could not switch to the downloaded Orbbec SDK: {e}");
            }
        }
    }
}

/// Completes what had to wait for a restart: a removal, or a downloaded
/// replacement. Call it at startup, before anything can load the library.
pub(crate) fn finish_pending() {
    if let Some(dir) = managed_dir() {
        finish_pending_at(&dir, &rename_fs);
    }
}

#[cfg(test)]
mod tests;
