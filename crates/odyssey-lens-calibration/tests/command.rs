//! Runs the command-line tool.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn solve(straighten: &Path, pictures: &[PathBuf]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_odyssey-lens-calibration"))
        .args(["solve", "--sensor", "pag", "--rows", "4", "--cols", "7"])
        .arg("--straighten")
        .arg(straighten)
        .args(pictures)
        .output()
        .expect("the tool starts")
}

#[test]
fn straightened_pictures_never_replace_a_file() {
    let folder = tempfile::tempdir().unwrap();
    let shots = folder.path();
    let other = shots.join("other");
    std::fs::create_dir(&other).unwrap();
    let pictures = [shots.join("1.png"), other.join("1.png")];
    for picture in &pictures {
        std::fs::write(picture, "original").unwrap();
    }

    let output = solve(shots, &pictures[..1]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(error.contains("exists already"), "{error}");

    let output = solve(&shots.join("new"), &pictures);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(error.contains("Two of the pictures"), "{error}");

    for picture in &pictures {
        assert_eq!(std::fs::read(picture).unwrap(), b"original");
    }
}
