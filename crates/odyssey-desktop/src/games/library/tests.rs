use std::io::Write as _;

use zip::write::{SimpleFileOptions, ZipWriter};

use super::*;

const LIMITS: Limits = Limits {
    bytes: 1024,
    files: 8,
};

fn manifest(id: &str, version: &str, platform: &str, program: &str) -> String {
    format!(
        r#"{{"schema":1,"id":"{id}","name":"Test game","version":"{version}","platform":"{platform}","program":"{program}"}}"#
    )
}

/// A game zip holding `manifest`, the program `bin/game`, and `extra` files.
fn zip_with(manifest: &str, extra: impl FnOnce(&mut ZipWriter<&File>)) -> File {
    let file = tempfile::tempfile().expect("temporary file");
    let mut zip = ZipWriter::new(&file);
    let plain = SimpleFileOptions::default();
    zip.start_file(MANIFEST, plain).unwrap();
    zip.write_all(manifest.as_bytes()).unwrap();
    zip.start_file("bin/game", plain.unix_permissions(0o755))
        .unwrap();
    zip.write_all(b"#!/bin/sh\n").unwrap();
    extra(&mut zip);
    zip.finish().unwrap();
    file
}

pub(in crate::games) fn game(version: &str) -> File {
    zip_with(
        &manifest("test", version, &archive::platform(), "bin/game"),
        |zip| {
            zip.start_file("data\\level", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(version.as_bytes()).unwrap();
        },
    )
}

fn put(root: &Path, version: &str, file: &File) -> Result<Installed, Failure> {
    install(
        root,
        "test",
        &Version::parse(version).unwrap(),
        file,
        LIMITS,
        &rename_fs,
    )
}

fn work_files(root: &Path) -> Vec<String> {
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with('.'))
        .collect()
}

#[test]
fn a_game_is_installed_found_after_a_restart_and_removed() {
    let root = tempfile::tempdir().unwrap();
    let installed = put(root.path(), "1.0.0", &game("1.0.0")).unwrap();
    assert_eq!(installed.name, "Test game");
    assert_eq!(
        std::fs::read(root.path().join("test/data/level")).unwrap(),
        b"1.0.0"
    );

    recover(root.path());
    assert_eq!(scan(root.path()), vec![installed]);

    remove(root.path(), "test").unwrap();
    assert_eq!(scan(root.path()), Vec::new());
    assert!(!root.path().join("test").exists());
    assert_eq!(work_files(root.path()), [""; 0]);
}

#[cfg(unix)]
#[test]
fn only_a_failure_the_user_did_not_ask_for_is_a_crash() {
    use std::os::unix::process::ExitStatusExt as _;

    // Wait statuses hold an exit code in the second byte and a signal in the first.
    let exit = |code: i32| ExitStatus::from_raw(code << 8);
    let signal = ExitStatus::from_raw;
    for status in [exit(0), exit(130), exit(143), signal(2), signal(15)] {
        assert!(!crashed(status), "{status}");
    }
    for status in [exit(1), exit(139), signal(6), signal(9), signal(11)] {
        assert!(crashed(status), "{status}");
    }
}

#[cfg(unix)]
#[test]
fn only_the_executable_bit_of_a_files_permissions_is_kept() {
    use std::os::unix::fs::PermissionsExt as _;

    let root = tempfile::tempdir().unwrap();
    put(root.path(), "1.0.0", &game("1.0.0")).unwrap();
    let executable = |name: &str| {
        let path = root.path().join("test").join(name);
        std::fs::metadata(path).unwrap().permissions().mode() & 0o111 != 0
    };
    assert!(executable("bin/game"));
    assert!(!executable("data/level"));
}

#[test]
fn an_update_replaces_the_whole_folder() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "1.0.0", &game("1.0.0")).unwrap();
    std::fs::write(root.path().join("test/stale"), b"").unwrap();

    let updated = put(root.path(), "1.1.0", &game("1.1.0")).unwrap();

    assert_eq!(updated.version, Version::new(1, 1, 0));
    assert!(!root.path().join("test/stale").exists());
    assert_eq!(work_files(root.path()), [""; 0]);
}

fn assert_kept(root: &Path, failure: &Failure, reason: Reason) {
    assert_eq!(failure.reason, reason, "{}", failure.detail);
    assert_eq!(
        find(root, "test").expect("old version").version,
        Version::new(1, 0, 0)
    );
    assert_eq!(
        std::fs::read(root.join("test/data/level")).unwrap(),
        b"1.0.0"
    );
    assert_eq!(work_files(root), [""; 0]);
}

#[test]
fn a_failed_update_keeps_the_old_version() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "1.0.0", &game("1.0.0")).unwrap();
    let platform = archive::platform();

    let cases = [
        (
            zip_with(&manifest("other", "2.0.0", &platform, "bin/game"), |_| {}),
            Reason::WrongGame,
        ),
        (game("2.0.1"), Reason::WrongGame),
        (
            zip_with(&manifest("test", "2.0.0", "plan9-mips", "bin/game"), |_| {}),
            Reason::WrongPlatform,
        ),
        (
            zip_with(&manifest("test", "2.0.0", &platform, "bin/gone"), |_| {}),
            Reason::Invalid,
        ),
        (
            zip_with(&manifest("test", "2.0.0", &platform, "bin"), |_| {}),
            Reason::Invalid,
        ),
    ];
    for (file, reason) in cases {
        let failure = put(root.path(), "2.0.0", &file).unwrap_err();
        assert_kept(root.path(), &failure, reason);
    }

    // Moving the old version aside works but moving the new one in does not.
    let staging = work_path(root.path(), "test", STAGING);
    let refuse_new = |from: &Path, to: &Path| {
        if from == staging {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        } else {
            std::fs::rename(from, to)
        }
    };
    let failure = install(
        root.path(),
        "test",
        &Version::new(2, 0, 0),
        &game("2.0.0"),
        LIMITS,
        &refuse_new,
    )
    .unwrap_err();
    let reason = if cfg!(windows) {
        Reason::InUse
    } else {
        Reason::Disk
    };
    assert_kept(root.path(), &failure, reason);
}

/// Rewrites every copy of one entry name, which the zip writer would refuse to repeat.
fn rename_entry(mut file: File, from: &[u8], to: &[u8]) -> File {
    assert_eq!(from.len(), to.len());
    let mut bytes = Vec::new();
    file.rewind().unwrap();
    file.read_to_end(&mut bytes).unwrap();
    for at in 0..=bytes.len() - from.len() {
        if &bytes[at..at + from.len()] == from {
            bytes[at..at + from.len()].copy_from_slice(to);
        }
    }
    let mut renamed = tempfile::tempfile().unwrap();
    renamed.write_all(&bytes).unwrap();
    renamed
}

#[test]
fn unsafe_archives_are_rejected_and_write_nothing_outside() {
    let good = || manifest("test", "1.0.0", &archive::platform(), "bin/game");
    let with_file = |name: &str| {
        zip_with(&good(), |zip| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
        })
    };
    let mut cases: Vec<(&str, File)> = [
        "../escape",
        "bin/../../escape",
        "bin\\..\\..\\escape",
        ".. /escape",
        "/absolute",
        "\\\\server\\share",
        "C:/windows",
        "bin/game:stream",
        "bin//double",
        "trailing.",
    ]
    .into_iter()
    .map(|name| (name, with_file(name)))
    .collect();
    cases.push((
        "symlink",
        zip_with(&good(), |zip| {
            zip.add_symlink("link", "/etc", SimpleFileOptions::default())
                .unwrap();
        }),
    ));
    cases.push((
        "the same name twice",
        rename_entry(with_file("bin/twin"), b"bin/twin", b"bin/game"),
    ));
    cases.push(("two separators, one path", with_file("bin\\game")));
    cases.push((
        "unpacks too large",
        zip_with(&good(), |zip| {
            zip.start_file("big", SimpleFileOptions::default()).unwrap();
            zip.write_all(&vec![0; LIMITS.bytes as usize]).unwrap();
        }),
    ));
    cases.push((
        "too many files",
        zip_with(&good(), |zip| {
            for n in 0..LIMITS.files {
                zip.start_file(format!("f{n}"), SimpleFileOptions::default())
                    .unwrap();
            }
        }),
    ));
    cases.push((
        "program outside the game",
        zip_with(
            &manifest("test", "1.0.0", &archive::platform(), "../game"),
            |_| {},
        ),
    ));

    for (what, file) in cases {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("games");
        let failure = put(&root, "1.0.0", &file).expect_err(what);
        assert_eq!(
            failure.reason,
            Reason::Invalid,
            "{what}: {}",
            failure.detail
        );
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            0,
            "{what} left files behind"
        );
        assert_eq!(
            std::fs::read_dir(parent.path()).unwrap().count(),
            1,
            "{what}"
        );
    }
}

#[test]
fn an_interrupted_swap_is_undone_at_the_next_start() {
    let root = tempfile::tempdir().unwrap();
    put(root.path(), "1.0.0", &game("1.0.0")).unwrap();
    std::fs::rename(
        root.path().join("test"),
        work_path(root.path(), "test", BACKUP),
    )
    .unwrap();
    std::fs::create_dir(work_path(root.path(), "test", STAGING)).unwrap();
    std::fs::write(work_path(root.path(), "test", ARCHIVE), b"half").unwrap();

    recover(root.path());

    assert_eq!(scan(root.path()).len(), 1);
    assert_eq!(work_files(root.path()), [""; 0]);
}
