//! Standalone bootloader and net-core releases of a board, the factory image assembled from
//! them, and the local packs that test an update through Odyssey Desktop.

use std::fs;
use std::path::Path;
use std::process::Stdio;

use eros::Context as _;
use odyssey_firmware_manifest::ReleaseSource;
use serde_json::json;

use super::board::{Board, Crate};
use super::{FileDigest, OUTPUT_DIR, download, listing, manifest};
use crate::cmd;

const RELEASES_BASE_URL: &str = "https://github.com/odysseyarm/odyssey/releases/download";
/// `requires_netcore` of an entry that carries its own net core.
const NO_NETCORE_FLOOR: &str = "0.0.0";
const KEEP_NOTE: &str =
    "Installed by the desktop updater when a firmware release names this release. Do not delete.";

/// A component released on its own.
#[derive(Clone, Copy)]
pub(super) enum Part {
    Bootloader,
    NetCore,
}

impl Part {
    /// Single-core marker bootloaders are factory-only. legacy-vm has no release recipe.
    pub(super) fn krate(self, board: &Board) -> eros::Result<&Crate> {
        match self {
            Self::Bootloader if board.name == "marker-control-board" => Ok(&board.bootloader),
            Self::Bootloader => {
                board.dual_core()?;
                Ok(&board.bootloader)
            }
            Self::NetCore => Ok(&board.dual_core()?.net_core),
        }
    }

    pub(super) fn dist_dir(self) -> &'static str {
        match self {
            Self::Bootloader => "dist-bootloader",
            Self::NetCore => "dist-netcore",
        }
    }

    /// The asset file name, without extension.
    pub(super) fn stem(self) -> &'static str {
        match self {
            Self::Bootloader => "stage2-bootloader",
            Self::NetCore => "net-core",
        }
    }

    pub(super) fn asset_stem(self, board: &Board) -> &'static str {
        if matches!(self, Self::Bootloader) && board.name == "marker-control-board" {
            "bootloader"
        } else {
            self.stem()
        }
    }

    fn tag(self, device: &str, version: &semver::Version) -> String {
        match self {
            Self::Bootloader => ReleaseSource::Bootloader { version },
            Self::NetCore => ReleaseSource::NetCore { version },
        }
        .tag(device)
    }

    /// Whether `version` names a historical counter release, never a new one.
    fn is_reserved(self, version: &semver::Version) -> bool {
        if !version.pre.is_empty() || !version.build.is_empty() {
            return false;
        }
        let triple = [version.major, version.minor, version.patch]
            .map(|part| u32::try_from(part).unwrap_or(u32::MAX));
        match self {
            Self::Bootloader => odyssey_version::legacy_bootloader_counter(triple).is_some(),
            Self::NetCore => odyssey_version::legacy_netcore_counter(triple).is_some(),
        }
    }

    /// The `release-*` task that publishes this component.
    fn task(self) -> &'static str {
        match self {
            Self::Bootloader => "release-bootloader",
            Self::NetCore => "release-netcore",
        }
    }

    fn title_and_notes(self, product: &str, version: &str) -> (String, String) {
        match self {
            Self::Bootloader => (
                format!("{product} bootloader {version}"),
                format!("{product} stage2 bootloader {version}. {KEEP_NOTE}"),
            ),
            Self::NetCore => (
                format!("{product} net-core release {version}"),
                format!(
                    "{product} net core (BLE controller) firmware, release {version}. {KEEP_NOTE}"
                ),
            ),
        }
    }
}

/// Returns the `SemVer` in `krate`'s `Cargo.toml`. Published images report exactly this.
fn package_semver(krate: &Crate) -> eros::Result<semver::Version> {
    let text = cmd::package_version(krate.dir)?;
    Ok(semver::Version::parse(&text)
        .with_context(|| format!("invalid SemVer {text:?} in {}", krate.dir))?)
}

/// Returns the version `krate`'s image reports when built under the current
/// `ODYSSEY_BUILD_VERSION`: stamped for a test build, plain for a published one.
fn image_identity(krate: &Crate) -> eros::Result<semver::Version> {
    let text =
        odyssey_version::component_version_for(&cmd::package_version(krate.dir)?, &cmd::root());
    Ok(semver::Version::parse(&text)
        .with_context(|| format!("invalid image version {text:?} for {}", krate.dir))?)
}

pub(super) fn publish(board: &Board, part: Part) -> eros::Result<()> {
    let (device, product) = if board.name == "marker-control-board" {
        (board.name, "Marker Control Board")
    } else {
        let dual = board.dual_core()?;
        (dual.device, dual.product)
    };
    cmd::require_clean_tree(board.dir)?;
    super::dist(board, part)?;
    let krate = part.krate(board)?;
    let version = package_semver(krate)?;
    if part.is_reserved(&version) {
        eros::bail!("version {version} is reserved for a historical counter release");
    }
    let tag = part.tag(device, &version);
    let commit = cmd::output(cmd::at(board.dir, "git").args(["rev-parse", "HEAD"]))?;
    cmd::require_merged_master(&commit)?;
    if release_exists(board, &tag)? {
        eros::bail!(
            "release {tag} already exists. Raise the version in {}.",
            krate.dir
        );
    }
    let (title, mut notes) = part.title_and_notes(product, &version.to_string());
    if board.name == "marker-control-board" {
        notes = format!(
            "Factory USB DFU bootloader release {version}. SWD installation only; application DFU cannot update this bootloader."
        );
    }
    notes = format!(
        "{}\n\n{notes}",
        crate::release::changelog(krate.dir, &version.to_string())?
    );
    let dist = part.dist_dir();
    if std::env::var("DRY_RUN").as_deref() == Ok("1") {
        println!("Dry run: would publish {tag} from {commit} with:");
        for (name, _) in listing(&board.path(dist))? {
            println!("{name}");
        }
        return Ok(());
    }
    let stem = part.asset_stem(board);
    cmd::run(
        cmd::at(board.dir, "gh")
            .args(["release", "create", &tag, "--draft", "--target", &commit])
            .args(["--title", &title, "--notes", &notes])
            .args(["bin", "hex", "elf"].map(|extension| format!("{dist}/{stem}.{extension}"))),
    )?;
    cmd::run(cmd::at(board.dir, "gh").args(["release", "edit", &tag, "--draft=false"]))?;
    println!("Published {tag}");
    Ok(())
}

fn release_exists(board: &Board, tag: &str) -> eros::Result<bool> {
    let status = cmd::at(board.dir, "gh")
        .args(["release", "view", tag])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("could not start `gh`")?;
    Ok(status.success())
}

struct Published {
    data: Vec<u8>,
    digest: FileDigest,
    version: semver::Version,
}
/// Downloads and hashes the published asset of `part`: releases built elsewhere are not
/// bit-identical to a local build.
fn published(board: &Board, part: Part, device: &str) -> eros::Result<Published> {
    let version = package_semver(part.krate(board)?)?;
    let tag = part.tag(device, &version);
    let base = std::env::var("RELEASES_BASE_URL").unwrap_or_else(|_| RELEASES_BASE_URL.to_owned());
    let data = download(&format!("{base}/{tag}/{}.bin", part.stem())).with_context(|| {
        format!(
            "no published release {tag}. Run `cargo xtask firmware {} {}` first.",
            board.name,
            part.task()
        )
    })?;
    let digest = FileDigest::of(&data);
    Ok(Published {
        data,
        digest,
        version,
    })
}

/// Assembles `build/merged.hex` from this build's application banks and the
/// published stage2 bootloader and net core, for factory programming.
pub(super) fn assemble_release(board: &Board) -> eros::Result<()> {
    let dual = board.dual_core()?;
    let version = build_version(board.dir)?;
    // The bootloader and net core are not among these: they are released on
    // their own and pinned from those releases below.
    for name in ["app-a.bin", "app-b.bin"] {
        if !board.path(OUTPUT_DIR).join(name).is_file() {
            eros::bail!(
                "{OUTPUT_DIR}/{name} not found. Run `cargo xtask firmware {} build` first.",
                board.name
            );
        }
    }
    let app_a = read_digest(board, "app-a.bin")?;
    let app_b = read_digest(board, "app-b.bin")?;
    let net_core = published(board, Part::NetCore, dual.device)?;
    let bootloader = published(board, Part::Bootloader, dual.device)?;
    let entry = json!({
        "version": version,
        "files": {
            "app-a": { "sha256": app_a.sha256, "size": app_a.size },
            "app-b": { "sha256": app_b.sha256, "size": app_b.size },
            "net-core": {
                "sha256": net_core.digest.sha256,
                "size": net_core.digest.size,
                "version": net_core.version.to_string(),
            },
            "stage2-bootloader": {
                "sha256": bootloader.digest.sha256,
                "size": bootloader.digest.size,
                "version": bootloader.version.to_string(),
            },
        },
    });
    if board.name == "lite1" {
        super::modern::assemble_release_lite1(
            &entry,
            &board.path(OUTPUT_DIR),
            &bootloader.data,
            &net_core.data,
        )
        .context("could not assemble integrity-header Lite1 release image")?;
    } else {
        super::modern::assemble_release_legacy(
            &entry,
            &board.path(OUTPUT_DIR),
            &bootloader.data,
            &net_core.data,
        )
        .context("could not assemble legacy ATS Lite release image")?;
    }
    println!(
        "Assembled {version} with stage2 bootloader {} and net core {}",
        bootloader.version, net_core.version
    );
    Ok(())
}

/// Writes a one-release pack from this checkout's build.
///
/// The entry requires the stage2 it carries, so hosts install that stage2 first. The stage2
/// and net-core versions are the identities the images report, which carry the build stamp of
/// a test build.
pub(super) fn local_pack(board: &Board, out: &Path, images: &Path) -> eros::Result<()> {
    if board.name == "marker-control-board" {
        let entry = json!({
            "version": build_version(board.dir)?,
            "requires_bootloader": package_semver(&board.bootloader)?.to_string(),
            "requires_netcore": NO_NETCORE_FLOOR,
            "files": { "app": {} },
        });
        return manifest::write_local_pack(
            out,
            images,
            board.name,
            entry,
            &board.oldest_updatable_bootloader,
        );
    }
    let dual = board.dual_core()?;
    let stage2 = image_identity(&board.bootloader)?;
    let net_core = image_identity(&dual.net_core)?;
    let floor = super::with_ats_ota_bootloader_floor(true, stage2.clone());
    if floor != stage2 {
        eros::bail!(
            "stage2 {stage2} is below the {} release floor {floor}",
            board.name
        );
    }
    let entry = json!({
        "version": build_version(board.dir)?,
        "requires_bootloader": stage2.to_string(),
        "requires_netcore": NO_NETCORE_FLOOR,
        "files": {
            "app-a": {},
            "app-b": {},
            "net-core": { "version": net_core.to_string() },
            "stage2-bootloader": { "version": stage2.to_string() },
        },
    });
    manifest::write_local_pack(
        out,
        images,
        dual.device,
        entry,
        &board.oldest_updatable_bootloader,
    )
}

fn read_digest(board: &Board, name: &str) -> eros::Result<FileDigest> {
    let path = board.path(OUTPUT_DIR).join(name);
    let data = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
    Ok(FileDigest::of(&data))
}

fn build_version(dir: impl AsRef<Path>) -> eros::Result<String> {
    let version = odyssey_version::version_for(&cmd::package_version(dir)?, &cmd::root());
    validate_build_version(&version)?;
    Ok(version)
}

fn validate_build_version(version: &str) -> eros::Result<()> {
    if let Err(error) = semver::Version::parse(version) {
        eros::bail!("invalid firmware build version {version:?}: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_keep_historical_counters_only_for_shipped_versions() {
        let tag = |part: Part, text: &str| part.tag("unit", &semver::Version::parse(text).unwrap());
        assert_eq!(tag(Part::NetCore, "0.0.3"), "unit-netcore-v3");
        assert_eq!(tag(Part::NetCore, "0.0.4"), "unit-netcore-v0.0.4");
        assert_eq!(tag(Part::NetCore, "0.1.0"), "unit-netcore-v0.1.0");
        assert_eq!(tag(Part::Bootloader, "0.0.5"), "unit-bootloader-v5");
        assert_eq!(tag(Part::Bootloader, "0.0.6"), "unit-bootloader-v0.0.6");
        assert!(Part::NetCore.is_reserved(&semver::Version::new(0, 0, 1)));
        assert!(!Part::NetCore.is_reserved(&semver::Version::new(0, 0, 4)));
        assert!(!Part::NetCore.is_reserved(&semver::Version::parse("0.0.1-dev").unwrap()));
    }

    #[test]
    fn firmware_build_versions_accept_semver_nightly_identity() {
        validate_build_version("1.2.3").expect("plain semver is accepted");
        validate_build_version("1.2.4-nightly.20261111.t201500.gabcdef012345")
            .expect("nightly identity is accepted");
        for bad in ["1.2", "v1.2.3", "1.2.3-nightly.20261111.020000.gabcdef"] {
            validate_build_version(bad).expect_err("invalid build version is rejected");
        }
    }
}
