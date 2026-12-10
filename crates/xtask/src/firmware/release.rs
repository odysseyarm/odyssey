use std::fs;
use std::path::Path;
use std::process::Stdio;

use eros::Context as _;
use serde_json::json;

use super::board::{Board, Crate};
use super::{FileDigest, OUTPUT_DIR, download, listing, manifest};
use crate::cmd;

const RELEASES_BASE_URL: &str = "https://github.com/odysseyarm/odyssey/releases/download";
const RELEASE_MACRO: &str = "macro_rules!release{()=>{";
const RELEASE_MACRO_END: &str = "};}";
const KEEP_NOTE: &str =
    "Installed by the desktop updater when a firmware release names this release. Do not delete.";

/// A component released on its own.
#[derive(Clone, Copy)]
pub(super) enum Part {
    Bootloader,
    NetCore,
}

fn legacy_bootloader_counter(version: &semver::Version) -> Option<u16> {
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    let triple = [
        u32::try_from(version.major).ok()?,
        u32::try_from(version.minor).ok()?,
        u32::try_from(version.patch).ok()?,
    ];
    odyssey_version::legacy_bootloader_counter(triple)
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
        let (kind, label) = match self {
            Self::Bootloader => {
                let legacy = legacy_bootloader_counter(version);
                (
                    "bootloader",
                    legacy.map_or_else(|| version.to_string(), |n| n.to_string()),
                )
            }
            Self::NetCore => ("netcore", version.patch.to_string()),
        };
        format!("{device}-{kind}-v{label}")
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

/// The digits of the last `macro_rules! release { () => { N }; }` in `source`,
/// whatever its layout. Spaces, tabs, CR and LF are dropped before matching.
pub(crate) fn counter(source: &str) -> Option<String> {
    let tokens: String = source
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
        .collect();
    let mut found = None;
    for (at, _) in tokens.match_indices(RELEASE_MACRO) {
        let rest = &tokens[at + RELEASE_MACRO.len()..];
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0 && rest[digits..].starts_with(RELEASE_MACRO_END) {
            found = Some(rest[..digits].to_owned());
        }
    }
    found
}

/// The release counter of `main_rs`, relative to the repository root.
fn read_counter(main_rs: &str) -> eros::Result<u32> {
    let path = cmd::root().join(main_rs);
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let Some(counter) = counter(&text) else {
        eros::bail!("no release counter found in {main_rs}");
    };
    let release = counter
        .parse::<u32>()
        .with_context(|| format!("release counter {counter} in {main_rs} does not fit 32 bits"))?;
    Ok(release)
}
fn version(part: Part, krate: &Crate) -> eros::Result<semver::Version> {
    match part {
        Part::Bootloader => {
            let text = cmd::package_version(krate.dir)?;
            Ok(semver::Version::parse(&text)
                .with_context(|| format!("invalid bootloader SemVer {text:?}"))?)
        }
        Part::NetCore => Ok(semver::Version::new(
            0,
            0,
            u64::from(read_counter(&krate.main_rs())?),
        )),
    }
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
    let version = version(part, krate)?;
    if matches!(part, Part::Bootloader) && legacy_bootloader_counter(&version).is_some() {
        eros::bail!("bootloader version {version} is reserved for a historical counter release");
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
    let label = if matches!(part, Part::NetCore) {
        version.patch.to_string()
    } else {
        version.to_string()
    };
    let (title, mut notes) = part.title_and_notes(product, &label);
    if board.name == "marker-control-board" {
        notes = format!(
            "Factory USB DFU bootloader release {version}. SWD installation only; application DFU cannot update this bootloader."
        );
    }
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
    release: u32,
}
/// Hash published asset: releases built elsewhere are not bit-identical.
fn published(board: &Board, part: Part, device: &str) -> eros::Result<Published> {
    let version = version(part, part.krate(board)?)?;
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
        release: if matches!(part, Part::NetCore) {
            version.patch as u32
        } else {
            0
        },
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
                "release": net_core.version.patch,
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
        bootloader.version, net_core.release
    );
    Ok(())
}

/// A one-release pack from this checkout's build. The entry requires the stage2
/// it carries, so hosts install that stage2 first.
pub(super) fn local_pack(board: &Board, out: &Path, images: &Path) -> eros::Result<()> {
    let stage2 = version(Part::Bootloader, &board.bootloader)?;
    if board.name == "marker-control-board" {
        let entry = json!({
            "version": build_version(board.dir)?,
            "requires_bootloader": stage2.to_string(),
            "requires_netcore": 0,
            "files": { "app": {} },
        });
        return manifest::write_local_pack(out, images, board.name, entry, &[]);
    }
    let dual = board.dual_core()?;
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
        "requires_netcore": 0,
        "files": {
            "app-a": {},
            "app-b": {},
            "net-core": { "release": read_counter(&dual.net_core.main_rs())? },
            "stage2-bootloader": { "version": stage2.to_string() },
        },
    });
    // Lite1's flash layout changed at the first integrity-header stage2.
    let factory_update_at = if board.name == "lite1" {
        vec![super::ATS_OTA_MIN_BOOTLOADER]
    } else {
        Vec::new()
    };
    manifest::write_local_pack(out, images, dual.device, entry, &factory_update_at)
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
    fn counter_reads_the_rustfmt_layout() {
        let source = "/// doc\nmacro_rules! release {\n    () => {\n        4\n    };\n}\n";
        assert_eq!(counter(source).as_deref(), Some("4"));
    }

    #[test]
    fn counter_ignores_layout_tabs_and_crlf() {
        assert_eq!(
            counter("macro_rules!release{()=>{12};}").as_deref(),
            Some("12")
        );
        assert_eq!(
            counter("macro_rules ! release\t{ ( ) =>\r\n{ 7 } ; }").as_deref(),
            Some("7")
        );
    }

    #[test]
    fn counter_is_absent_without_a_numeric_literal() {
        assert_eq!(counter("fn main() {}"), None);
        assert_eq!(counter("macro_rules! release { () => { RELEASE }; }"), None);
        assert_eq!(counter("macro_rules! release { () => { }; }"), None);
        assert_eq!(counter("macro_rules! release { () => { 3 } }"), None);
        assert_eq!(counter("macro_rules! release { () => { 3u16 }; }"), None);
    }

    #[test]
    fn counter_takes_the_last_declaration_and_keeps_the_digits_verbatim() {
        let source =
            "macro_rules! release { () => { 1 }; }\nmacro_rules! release { () => { 007 }; }";
        assert_eq!(counter(source).as_deref(), Some("007"));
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
