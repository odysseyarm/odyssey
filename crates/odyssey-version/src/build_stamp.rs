//! Build-script helpers that choose the version a build reports: an explicit
//! `ODYSSEY_BUILD_VERSION`, or a development stamp from the source revision.

use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE_REV_ENV: &str = "ODYSSEY_SOURCE_REV";
const SOURCE_DIRTY_ENV: &str = "ODYSSEY_SOURCE_DIRTY";

/// Returns an explicit build version or a development stamp for `root`.
///
/// The revision comes from `ODYSSEY_SOURCE_REV` and `ODYSSEY_SOURCE_DIRTY` when both are set,
/// otherwise from jj, then Git. Missing provenance produces `-dev`.
///
/// # Panics
/// Panics if an explicit version or source-provenance environment value is invalid.
pub fn version_for(package_version: &str, root: &Path) -> String {
    if let Ok(version) = std::env::var("ODYSSEY_BUILD_VERSION")
        && !version.is_empty()
    {
        assert!(
            valid_build_version(&version),
            "invalid ODYSSEY_BUILD_VERSION: {version}"
        );
        return version;
    }

    match nix_source() {
        Ok(Some((revision, dirty))) => {
            return development_version(package_version, Some(&revision), dirty);
        }
        Ok(None) => {}
        Err(error) => panic!("invalid source provenance: {error}"),
    }

    let Some(root) = repository_root(root) else {
        return development_version(package_version, None, false);
    };
    let Some((revision, dirty)) = vcs_source(&root) else {
        return development_version(package_version, None, false);
    };
    development_version(package_version, Some(&revision), dirty)
}

/// Returns the identity of a bootloader or net core built alongside an application.
///
/// An explicit `ODYSSEY_BUILD_VERSION` names the application. A stable one leaves the
/// component at its own package version; a Nightly or development one gives the component
/// the same stamp on its own next patch, so a test build never reports a published version.
///
/// # Panics
/// Panics if an explicit version or source-provenance environment value is invalid.
pub fn component_version_for(package_version: &str, root: &Path) -> String {
    match std::env::var("ODYSSEY_BUILD_VERSION") {
        Ok(version) if !version.is_empty() => {
            assert!(
                valid_build_version(&version),
                "invalid ODYSSEY_BUILD_VERSION: {version}"
            );
            stamp_component(package_version, &version)
        }
        _ => version_for(package_version, root),
    }
}

fn stamp_component(package_version: &str, application_version: &str) -> String {
    match application_version.split_once('-') {
        None => package_version.to_owned(),
        Some((_, stamp)) => format!("{}-{stamp}", next_patch(package_version)),
    }
}

fn next_patch(package_version: &str) -> String {
    assert!(
        valid_build_version(package_version) && !package_version.contains(['-', '+']),
        "development builds require a numeric package version with u32 components"
    );
    let (prefix, patch) = package_version
        .rsplit_once('.')
        .expect("validated version has three components");
    let patch = patch
        .parse::<u32>()
        .ok()
        .and_then(|patch| patch.checked_add(1))
        .expect("patch version leaves room for a development build");
    format!("{prefix}.{patch}")
}

/// Emits Cargo rebuild triggers for version overrides and tracked source changes.
pub fn track_build_inputs(root: &Path) {
    println!("cargo:rerun-if-env-changed=ODYSSEY_BUILD_VERSION");
    println!("cargo:rerun-if-env-changed={SOURCE_REV_ENV}");
    println!("cargo:rerun-if-env-changed={SOURCE_DIRTY_ENV}");

    if let Some(root) = repository_root(root) {
        if root.join(".jj").is_dir() {
            println!(
                "cargo:rerun-if-changed={}",
                root.join(".jj/working_copy/checkout").display()
            );
            track_files(&root, "jj", &["file", "list"]);
        } else if root.join(".git").exists() {
            if let Some(index) = git_path(&root, "index") {
                println!("cargo:rerun-if-changed={}", index.display());
            }
            println!(
                "cargo:rerun-if-changed={}",
                root.join(".git/HEAD").display()
            );
            track_files(&root, "git", &["ls-files", "--cached"]);
        }
    }
}

fn track_files(root: &Path, program: &str, args: &[&str]) {
    if let Some(files) = run(root, program, args) {
        for file in files.lines().filter(|file| !file.is_empty()) {
            println!("cargo:rerun-if-changed={}", root.join(file).display());
        }
    }
}

fn nix_source() -> Result<Option<(String, bool)>, &'static str> {
    let revision = std::env::var(SOURCE_REV_ENV).ok();
    let dirty = std::env::var(SOURCE_DIRTY_ENV).ok();
    match (revision, dirty) {
        (None, None) => Ok(None),
        (Some(revision), Some(dirty)) => {
            let dirty = match dirty.as_str() {
                "true" => true,
                "false" => false,
                _ => return Err("ODYSSEY_SOURCE_DIRTY must be true or false"),
            };
            if !valid_revision(&revision) {
                return Err("ODYSSEY_SOURCE_REV must contain at least 12 hexadecimal digits");
            }
            Ok(Some((revision, dirty)))
        }
        _ => Err("ODYSSEY_SOURCE_REV and ODYSSEY_SOURCE_DIRTY must be set together"),
    }
}

/// A development build precedes the release that follows `package_version`,
/// so its stamp carries the next patch, as nightly stamps do.
fn development_version(package_version: &str, revision: Option<&str>, dirty: bool) -> String {
    let next = next_patch(package_version);
    let Some(revision) = revision.filter(|revision| valid_revision(revision)) else {
        return format!("{next}-dev");
    };
    let revision = revision[..12].to_ascii_lowercase();
    format!(
        "{next}-dev+g{revision}{}",
        if dirty { ".dirty" } else { "" }
    )
}

fn valid_semver(version: &str) -> bool {
    let (without_metadata, metadata) = match version.split_once('+') {
        Some((left, right)) => (left, Some(right)),
        None => (version, None),
    };
    if metadata.is_some_and(|value| !valid_identifiers(value, false)) {
        return false;
    }
    let (core, prerelease) = match without_metadata.split_once('-') {
        Some((left, right)) => (left, Some(right)),
        None => (without_metadata, None),
    };
    let mut numbers = core.split('.');
    if !(0..3).all(|_| {
        numbers.next().is_some_and(|number| {
            !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
                && (number == "0" || !number.starts_with('0'))
                && number.parse::<u32>().is_ok()
        })
    }) || numbers.next().is_some()
    {
        return false;
    }
    prerelease.is_none_or(|value| valid_identifiers(value, true))
}
fn valid_build_version(version: &str) -> bool {
    if !valid_semver(version) {
        return false;
    }
    let Some((_, suffix)) = version.split_once('-') else {
        return !version.contains('+');
    };
    if suffix == "dev" {
        return true;
    }
    if let Some(metadata) = suffix.strip_prefix("dev+g") {
        let revision = metadata.strip_suffix(".dirty").unwrap_or(metadata);
        return revision.len() == 12
            && revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    }
    let Some(nightly) = suffix.strip_prefix("nightly.") else {
        return false;
    };
    nightly.len() == 30
        && nightly.as_bytes()[0..8].iter().all(u8::is_ascii_digit)
        && nightly.as_bytes()[8..10] == *b".t"
        && nightly.as_bytes()[10..16].iter().all(u8::is_ascii_digit)
        && nightly.as_bytes()[16..18] == *b".g"
        && nightly.as_bytes()[18..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
}

fn valid_identifiers(value: &str, reject_numeric_leading_zero: bool) -> bool {
    !value.is_empty()
        && value.split('.').all(|identifier| {
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && (!reject_numeric_leading_zero
                    || !identifier.bytes().all(|byte| byte.is_ascii_digit())
                    || identifier == "0"
                    || !identifier.starts_with('0'))
        })
}
fn valid_revision(revision: &str) -> bool {
    revision.len() >= 12 && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn repository_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|path| path.join(".jj").is_dir() || path.join(".git").exists())
        .map(Path::to_path_buf)
}
fn vcs_source(root: &Path) -> Option<(String, bool)> {
    if root.join(".jj").is_dir() {
        let status = run(root, "jj", &["status"])?;
        let dirty = !status.contains("The working copy has no changes.");
        let revision = run(
            root,
            "jj",
            &["log", "--no-graph", "-r", "@-", "-T", "commit_id"],
        )?;
        return valid_revision(&revision).then_some((revision, dirty));
    }

    let revision = run(root, "git", &["rev-parse", "HEAD"])?;
    if !valid_revision(&revision) {
        return None;
    }
    let dirty = !run(
        root,
        "git",
        &["status", "--porcelain", "--untracked-files=normal"],
    )?
    .is_empty();
    Some((revision, dirty))
}

fn run(root: &Path, program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
        .map(|output| output.trim().to_owned())
}

fn git_path(root: &Path, path: &str) -> Option<PathBuf> {
    let output = run(root, "git", &["rev-parse", "--git-path", path])?;
    Some(root.join(output))
}

#[cfg(test)]
mod tests {
    use super::valid_build_version;

    #[test]
    fn accepts_stable_nightly_and_development_versions() {
        for version in [
            "1.2.3",
            "1.2.3-nightly.20261111.t201500.gabcdef012345",
            "1.2.3-dev",
            "1.2.3-dev+gabcdef012345.dirty",
        ] {
            assert!(valid_build_version(version), "{version:?}");
        }
    }

    #[test]
    fn rejects_malformed_build_overrides() {
        for version in ["", "1.2", "v1.2.3", "1.2.3-dev.dirty", "01.2.3", "1.2.3+"] {
            assert!(!valid_build_version(version), "{version:?}");
        }
    }
    use super::{development_version, valid_revision};

    #[test]
    fn formats_known_development_revisions() {
        let revision = "ABCDEF0123456789abcdef0123456789abcdef01";
        assert_eq!(
            development_version("1.2.3", Some(revision), false),
            "1.2.4-dev+gabcdef012345"
        );
        assert_eq!(
            development_version("1.2.3", Some(revision), true),
            "1.2.4-dev+gabcdef012345.dirty"
        );
    }

    #[test]
    fn source_absence_never_claims_commit_identity() {
        assert_eq!(development_version("1.2.3", None, false), "1.2.4-dev");
        assert_eq!(
            development_version("1.2.3", Some("not-a-revision"), false),
            "1.2.4-dev"
        );
    }

    #[test]
    fn accepts_only_full_hex_revision_inputs() {
        assert!(valid_revision("abcdef0123456789"));
        assert!(!valid_revision("abcdef01234"));
        assert!(!valid_revision("abcdef01234g"));
    }

    #[test]
    fn components_share_the_application_stamp_on_their_own_version() {
        use super::stamp_component;
        assert_eq!(stamp_component("0.0.6", "0.1.16"), "0.0.6");
        assert_eq!(
            stamp_component("0.0.6", "0.1.17-nightly.20261212.t030641.gabcdef012345"),
            "0.0.7-nightly.20261212.t030641.gabcdef012345"
        );
        assert_eq!(
            stamp_component("0.1.0", "0.1.17-dev+gabcdef012345.dirty"),
            "0.1.1-dev+gabcdef012345.dirty"
        );
    }
}
