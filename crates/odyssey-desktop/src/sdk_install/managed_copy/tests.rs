use std::io::{Error, ErrorKind};

use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("odyssey-sdk-swap-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A copy of the SDK with a library and an extension, as `contents` says.
fn copy(dir: &Path, contents: &str) {
    std::fs::create_dir_all(dir.join("extensions")).unwrap();
    std::fs::write(dir.join("OrbbecSDK.dll"), contents).unwrap();
    std::fs::write(dir.join("extensions/ext.dll"), contents).unwrap();
}

fn read(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("OrbbecSDK.dll")).unwrap()
}

/// Windows refusing to move a directory with a mapped library in it.
fn in_use(_: &Path, _: &Path) -> io::Result<()> {
    Err(Error::new(ErrorKind::PermissionDenied, "in use"))
}

#[test]
fn a_finished_download_replaces_the_old_copy_whole() {
    let root = scratch("replace");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");

    swap_in(&staging, &dest, &rename_fs).unwrap();

    assert_eq!(read(&dest), "new");
    assert!(!staging.exists());
    assert!(
        !sibling(&dest, "old").exists(),
        "the old copy is cleaned up"
    );
    assert!(
        !dest.join(STAGED_OK).exists(),
        "the marker does not outlive the swap"
    );
}

#[test]
fn a_copy_in_use_is_left_exactly_as_it_was() {
    // The library is mapped, so the move fails. Nothing may have been deleted by
    // then: a running SDK loads its extensions lazily.
    let root = scratch("in-use");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");

    assert!(matches!(
        swap_in(&staging, &dest, &in_use).unwrap(),
        Swap::AfterRestart
    ));

    assert_eq!(read(&dest), "old");
    assert_eq!(
        std::fs::read_to_string(dest.join("extensions/ext.dll")).unwrap(),
        "old"
    );
    assert_eq!(
        read(&staging),
        "new",
        "the download waits for the next start"
    );
}

#[test]
fn a_failed_swap_puts_the_old_copy_back() {
    // Moving the old copy aside works but moving the new one in does not.
    let root = scratch("restore");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    let only_the_first_move = |from: &Path, to: &Path| {
        if from == staging {
            Err(Error::new(
                ErrorKind::PermissionDenied,
                "cannot move the new copy",
            ))
        } else {
            std::fs::rename(from, to)
        }
    };

    assert!(swap_in(&staging, &dest, &only_the_first_move).is_err());

    assert_eq!(read(&dest), "old", "the user still has a working SDK");
}

#[test]
fn the_next_start_switches_to_a_finished_download() {
    let root = scratch("next-start");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    std::fs::write(staging.join(STAGED_OK), b"").unwrap();

    finish_pending_at(&dest, &rename_fs);

    assert_eq!(read(&dest), "new");
    assert!(!staging.exists());
}

#[test]
fn the_next_start_ignores_a_download_that_did_not_finish() {
    let root = scratch("unfinished");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "half"); // no STAGED_OK

    finish_pending_at(&dest, &rename_fs);

    assert_eq!(read(&dest), "old");
}

#[test]
fn removing_a_copy_deletes_it_and_a_waiting_download() {
    let root = scratch("remove");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    copy(&staging_dir(&dest), "new");
    std::fs::write(removal_marker(&dest), b"").unwrap(); // left by an earlier attempt

    assert_eq!(remove_at_with(&dest, &rename_fs).unwrap(), Removal::Removed);

    assert!(!dest.exists());
    assert!(!staging_dir(&dest).exists());
    assert!(!removal_marker(&dest).exists());
}

#[test]
fn removing_a_copy_that_is_already_gone_is_not_an_error() {
    let root = scratch("gone");
    assert_eq!(
        remove_at_with(&root.join(DIR_NAME), &rename_fs).unwrap(),
        Removal::Removed
    );
}

#[test]
fn a_copy_in_use_is_marked_for_removal_and_not_touched() {
    let root = scratch("remove-in-use");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");

    assert_eq!(
        remove_at_with(&dest, &in_use).unwrap(),
        Removal::AfterRestart
    );

    assert!(
        removal_marker(&dest).exists(),
        "the next start finishes the job"
    );
    assert_eq!(read(&dest), "old");
    assert_eq!(
        std::fs::read_to_string(dest.join("extensions/ext.dll")).unwrap(),
        "old"
    );

    // The next start, with nothing holding it, completes the removal.
    finish_pending_at(&dest, &rename_fs);
    assert!(!dest.exists() && !removal_marker(&dest).exists());
}

#[test]
fn a_removal_asked_for_after_a_download_wins_at_the_next_start() {
    let root = scratch("remove-wins");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    std::fs::write(staging.join(STAGED_OK), b"").unwrap();
    std::fs::write(removal_marker(&dest), b"").unwrap();

    finish_pending_at(&dest, &rename_fs);

    assert!(!dest.exists(), "the user asked for it to go");
    assert!(!staging.exists());
}
#[test]
fn a_later_download_supersedes_a_deferred_removal() {
    let root = scratch("download-after-remove");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    assert_eq!(
        remove_at_with(&dest, &in_use).unwrap(),
        Removal::AfterRestart
    );
    let staging = prepare_staging(&dest).unwrap();
    copy(&staging, "new");
    std::fs::write(staging.join(STAGED_OK), b"").unwrap();

    assert!(matches!(
        swap_in(&staging, &dest, &in_use).unwrap(),
        Swap::AfterRestart
    ));
    finish_pending_at(&dest, &rename_fs);

    assert_eq!(read(&dest), "new");
    assert!(!removal_marker(&dest).exists());
}

#[cfg(windows)]
#[test]
fn a_windows_sharing_violation_defers_without_modifying_the_running_copy() {
    let root = scratch("sharing-violation");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    let sharing_violation = |_: &Path, _: &Path| Err(Error::from_raw_os_error(32));

    assert!(matches!(
        swap_in(&staging, &dest, &sharing_violation).unwrap(),
        Swap::AfterRestart
    ));
    assert_eq!(read(&dest), "old");
    assert_eq!(read(&staging), "new");
}

#[test]
fn a_non_lock_move_failure_is_reported_without_touching_the_old_copy() {
    let root = scratch("fatal-move");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    let fail = |_: &Path, _: &Path| Err(Error::other("filesystem failure"));

    let error = swap_in(&staging, &dest, &fail).err().unwrap();

    assert_eq!(error.to_string(), "filesystem failure");
    assert_eq!(read(&dest), "old");
    assert_eq!(read(&staging), "new");
}

#[test]
fn a_failed_rollback_reports_both_errors_and_retains_the_backup() {
    let root = scratch("failed-rollback");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    let staging = staging_dir(&dest);
    copy(&staging, "new");
    let fail_after_move = |from: &Path, to: &Path| {
        if from == dest {
            std::fs::rename(from, to)
        } else if from == staging {
            Err(Error::other("install failed"))
        } else {
            Err(Error::other("rollback failed"))
        }
    };

    let error = swap_in(&staging, &dest, &fail_after_move).err().unwrap();
    let message = error.to_string();
    assert!(message.contains("install failed"), "{message}");
    assert!(message.contains("rollback failed"), "{message}");
    assert_eq!(read(&sibling(&dest, "old")), "old");
    assert_eq!(read(&staging), "new");
}

#[test]
fn failed_staging_cleanup_does_not_report_removal_or_reinstall_the_sdk() {
    let root = scratch("failed-remove-cleanup");
    let dest = root.join(DIR_NAME);
    copy(&dest, "old");
    // A damaged staging path is not a directory and cannot be cleaned with
    // remove_dir_all. It must not be ignored while claiming success.
    std::fs::write(staging_dir(&dest), b"damaged").unwrap();

    remove_at_with(&dest, &rename_fs).unwrap_err();
    assert!(removal_marker(&dest).exists());
    finish_pending_at(&dest, &rename_fs);
    assert_eq!(read(&dest), "old");

    std::fs::remove_file(staging_dir(&dest)).unwrap();
    finish_pending_at(&dest, &rename_fs);
    assert!(!dest.exists());
    assert!(!removal_marker(&dest).exists());
}
