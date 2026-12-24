//! Local firmware packs, which test an update through Odyssey Desktop.

use std::path::Path;

use eros::Context as _;
use serde_json::json;

use super::board::{Board, Crate};
use super::manifest;
use crate::cmd;

/// `requires_netcore` of an entry that carries its own net core.
const NO_NETCORE_FLOOR: &str = "0.0.0";

/// Returns the `SemVer` in `krate`'s `Cargo.toml`. Stable images report exactly this.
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
    fn firmware_build_versions_accept_semver_nightly_identity() {
        validate_build_version("1.2.3").expect("plain semver is accepted");
        validate_build_version("1.2.4-nightly.20261111.t201500.gabcdef012345")
            .expect("nightly identity is accepted");
        for bad in ["1.2", "v1.2.3", "1.2.3-nightly.20261111.020000.gabcdef"] {
            validate_build_version(bad).expect_err("invalid build version is rejected");
        }
    }
}
