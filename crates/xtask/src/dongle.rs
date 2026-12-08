use std::fs;
use std::path::{Path, PathBuf};

use eros::Context as _;

use crate::cmd;

const DIR: &str = "firmware/dongle-fw";
const BOOTLOADER_DIR: &str = "firmware/dongle-bootloader";
const TARGET: &str = "thumbv7em-none-eabihf";
const BIN: &str = "dongle-fw";
const BOOTLOADER_BIN: &str = "dongle-bootloader";
const BUILT: &str = "target/thumbv7em-none-eabihf/release";
const CHIP: &str = "nRF52840_xxAA";
const BRIDGE_SIZE: usize = 204_800;

const HW_VERSION: &str = "52";
/// nrf-sdc links no `SoftDevice`, so the DFU package requires none.
const SD_REQ: &str = "0x00";
/// A dongle's stock bootloader is Nordic's open secure bootloader. It only
/// accepts packages signed with the vendor's own key and rejects anything else
/// without a chip erase. Fanstel publishes its key at `fanstel.com/s/private.pem`,
/// Laird (Ezurio) in `LairdCP/Nordic_DFU_BL654_USB` as `laird_dongle_public.pem`.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Vendor {
    Fanstel,
    Laird,
}

impl Vendor {
    const ALL: [Self; 2] = [Self::Fanstel, Self::Laird];

    const fn name(self) -> &'static str {
        match self {
            Self::Fanstel => "fanstel",
            Self::Laird => "laird",
        }
    }

    const fn key_file(self) -> &'static str {
        match self {
            Self::Fanstel => "fanstel-debug.pem",
            Self::Laird => "laird-dongle.pem",
        }
    }
}

#[derive(clap::Subcommand)]
pub(crate) enum Cmd {
    /// Build app.bin and four vendor-signed provisioning ZIPs in firmware/dongle-fw/dist.
    Dist,
    /// Fail when tracked files differ from HEAD: the check `dist` runs before
    /// building. A build from a prebuilt tree (`ODYSSEY_PREBUILT`) cannot run it,
    /// because that tree is built from a source copy without git metadata, so the
    /// release workflow runs this on the real checkout first.
    CheckClean,
    /// Print build and distribution paths.
    Paths,
    /// Print the defmt log the firmware writes to its serial port.
    Attach {
        #[arg(long, default_value = "COM79")]
        port: String,
    },
    /// Build and run on an nRF52840 DK with RTT logging (probe-rs).
    FlashDk,
    /// Build and program the app over SWD (probe-rs), erasing only its sectors.
    /// Needs the Odyssey stage already installed.
    FlashSwd,
    /// Add the published release to the nightly manifest so desktops prompt for it.
    /// Run after the release workflow has published the assets.
    GenRelease {
        /// The oldest Odyssey Desktop this firmware is required and tested with.
        min_desktop: String,
    },
    /// Attach probe-rs to a running DK.
    AttachDk,
    /// Write an offline firmware pack holding this checkout's app and stage
    /// packages, to test setup and updates through Odyssey Desktop before
    /// publishing. Point Desktop at OUT with `ODYSSEY_OFFLINE=1` and
    /// `ODYSSEY_FIRMWARE_PACK_DIR`.
    LocalPack {
        /// The folder to write the pack into.
        out: PathBuf,
        /// Prebuilt `dist` output, such as a Nix `dongle-dist` output.
        /// Without it, `dist` runs first; it needs a clean tree.
        #[arg(long)]
        images: Option<PathBuf>,
    },
}

pub(crate) fn run(command: Cmd) -> eros::Result<()> {
    match command {
        Cmd::GenRelease { min_desktop } => crate::firmware::gen_asset_release(
            "dongle",
            &cmd::package_version(DIR)?,
            &semver::Version::parse(&cmd::package_version(BOOTLOADER_DIR)?)?,
            &min_desktop,
            &[
                "app",
                "bridge-fanstel",
                "bridge-laird",
                "bootloader-fanstel",
                "bootloader-laird",
            ],
        ),
        Cmd::LocalPack { out, images } => crate::firmware::write_local_pack(
            &out,
            &if let Some(images) = images {
                images
            } else {
                dist()?;
                cmd::root().join(DIR).join("dist")
            },
            "dongle",
            serde_json::json!({
                "version": odyssey_version::version_for(&cmd::package_version(DIR)?, &cmd::root()),
                "requires_bootloader": cmd::package_version(BOOTLOADER_DIR)?,
                "requires_netcore": 0,
                "files": {
                    "app": {},
                    "bridge-fanstel": {},
                    "bridge-laird": {},
                    "bootloader-fanstel": {},
                    "bootloader-laird": {},
                },
            }),
        ),
        Cmd::FlashSwd => {
            let source = build(DIR, BIN)?;
            cmd::run(
                cmd::at(DIR, "probe-rs")
                    .args(["download", "--chip", CHIP, "--verify", "--reset"])
                    .arg(source),
            )
        }
        Cmd::Dist => dist(),
        Cmd::CheckClean => {
            cmd::require_clean_tree(DIR)?;
            cmd::require_clean_tree(BOOTLOADER_DIR)
        }
        Cmd::Paths => {
            println!("App ELF: {DIR}/{BUILT}/{BIN}");
            println!("Stage ELF: {BOOTLOADER_DIR}/{BUILT}/{BOOTLOADER_BIN}");
            println!("Release assets: {DIR}/dist");
            Ok(())
        }
        Cmd::Attach { port } => cmd::run(
            cmd::at(DIR, "defmt-print")
                .args(["--log-format", "oneline", "-e"])
                .arg(elf())
                .args(["serial", "--dtr", "--path", &port]),
        ),
        Cmd::FlashDk => cmd::run(cmd::at(DIR, "cargo").args([
            "run",
            "--release",
            "--config",
            ".cargo/config-dk.toml",
            "--features",
            "rtt",
        ])),
        Cmd::AttachDk => cmd::run(
            cmd::at(DIR, "probe-rs")
                .args(["attach", "--chip", CHIP])
                .arg(elf()),
        ),
    }
}

fn elf() -> String {
    format!("./{BUILT}/{BIN}")
}

fn package(kind: &str, vendor: Vendor) -> String {
    format!("{kind}-{}.zip", vendor.name())
}

fn build(dir: &str, bin: &str) -> eros::Result<PathBuf> {
    let source = if let Some(tree) = crate::firmware::prebuilt() {
        tree.join(dir).join(BUILT).join(bin)
    } else {
        cmd::run(cmd::at(dir, "cargo").args([
            "build",
            "--release",
            "--bin",
            bin,
            "--target",
            TARGET,
        ]))?;
        cmd::root().join(dir).join(BUILT).join(bin)
    };
    if !source.is_file() {
        eros::bail!("missing ELF: {}", source.display());
    }
    Ok(source)
}

fn objcopy(source: &Path, output: &Path) -> eros::Result<()> {
    cmd::run(
        cmd::at(DIR, cmd::llvm_objcopy()?)
            .args(["-O", "binary"])
            .arg(source)
            .arg(output),
    )
}

fn flash_size(region: &str) -> eros::Result<usize> {
    let memory = fs::read_to_string(cmd::root().join("firmware/memory/memory-dongle.kdl"))?;
    let memory = match memory.parse::<memory_spec::MemorySpec>() {
        Ok(memory) => memory,
        Err(error) => eros::bail!("invalid dongle memory layout: {error}"),
    };
    Ok(usize::try_from(memory.regions()["flash"][region].length())?)
}

fn app_image(built: &Path) -> eros::Result<()> {
    let source = build(DIR, BIN)?;
    cmd::print_size(DIR, &source)?;
    let output = built.join("app.bin");
    objcopy(&source, &output)?;
    let len = fs::metadata(&output)?.len();
    if len == 0 || len > flash_size("app_flash")? as u64 {
        eros::bail!("dongle application exceeds active-slot bounds");
    }
    Ok(())
}

fn stage_packages() -> eros::Result<()> {
    let version = application_version(&cmd::package_version(BOOTLOADER_DIR)?)?.to_string();
    let source = build(BOOTLOADER_DIR, BOOTLOADER_BIN)?;
    let built = cmd::root().join(DIR).join(BUILT);
    fs::create_dir_all(&built)?;
    let raw = built.join("bootloader.bin");
    objcopy(&source, &raw)?;
    let len = fs::metadata(&raw)?.len();
    if len == 0 || len > flash_size("stage")? as u64 {
        eros::bail!("dongle stage exceeds its flash region");
    }
    for kind in ["bootloader", "bridge"] {
        let padded;
        let binary = if kind == "bridge" {
            let stage = bridge_payload();
            padded = built.join("bridge.bin");
            fs::write(&padded, stage)?;
            &padded
        } else {
            &raw
        };
        for vendor in Vendor::ALL {
            let pkg = built.join(package(kind, vendor));
            cmd::run(
                cmd::at(DIR, "nrfutil")
                    .args([
                        "nrf5sdk-tools",
                        "pkg",
                        "generate",
                        "--hw-version",
                        HW_VERSION,
                        "--application-version",
                        &version,
                        "--sd-req",
                        SD_REQ,
                        "--application",
                    ])
                    .arg(binary)
                    .args(["--key-file", vendor.key_file()])
                    .arg(&pkg),
            )?;
            println!("PKG ({}): {}", vendor.name(), pkg.display());
        }
    }
    Ok(())
}

/// An inert image that only moves the factory bootloader's recorded application
/// size. It must not be the stage: Odyssey DFU would then be offered inside a span
/// the factory bootloader checksums. The reset handler parks until the next reset.
fn bridge_payload() -> Vec<u8> {
    let mut bridge = vec![0xff; BRIDGE_SIZE];
    bridge[..4].copy_from_slice(&0x2000_1000_u32.to_le_bytes());
    bridge[4..8].copy_from_slice(&0x0000_1009_u32.to_le_bytes());
    // Thumb `b .` at 0x1008.
    bridge[8..10].copy_from_slice(&[0xfe, 0xe7]);
    bridge
}

fn dist() -> eros::Result<()> {
    if crate::firmware::prebuilt().is_none() {
        cmd::require_clean_tree(DIR)?;
        cmd::require_clean_tree(BOOTLOADER_DIR)?;
    }
    let crate_dir = cmd::root().join(DIR);
    let built = crate_dir.join(BUILT);
    fs::create_dir_all(&built)?;
    app_image(&built)?;
    stage_packages()?;
    let out = crate_dir.join("dist");
    if out.exists() {
        fs::remove_dir_all(&out).with_context(|| format!("removing {}", out.display()))?;
    }
    fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    copy(&built.join("app.bin"), &out.join("app.bin"))?;
    for vendor in Vendor::ALL {
        for kind in ["bootloader", "bridge"] {
            let name = package(kind, vendor);
            copy(&built.join(&name), &out.join(&name))?;
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> eros::Result<()> {
    let bytes = fs::copy(from, to)
        .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
    println!("{bytes:>10} {}", to.display());
    Ok(())
}

/// The bootloader refuses a package whose application-version is below the one
/// already flashed, so this has to rise with every release. major*10000 +
/// minor*100 + patch keeps it monotonic and readable: 0.1.10 -> 110.
fn application_version(version: &str) -> eros::Result<u32> {
    let version = semver::Version::parse(version)?;
    if !version.pre.is_empty()
        || !version.build.is_empty()
        || version.minor >= 100
        || version.patch >= 100
    {
        eros::bail!("version {version} cannot be encoded as a Nordic application version");
    }
    let number = version
        .major
        .checked_mul(10000)
        .and_then(|major| major.checked_add(version.minor * 100 + version.patch))
        .context("Nordic application version overflows")?;
    Ok(u32::try_from(number)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_is_an_inert_image_of_the_bridge_size() {
        let bridge = bridge_payload();
        assert_eq!(bridge.len(), BRIDGE_SIZE);
        assert_eq!(bridge[..10], [0, 0x10, 0, 0x20, 9, 0x10, 0, 0, 0xfe, 0xe7]);
        assert!(bridge[10..].iter().all(|&byte| byte == 0xff));
    }

    #[test]
    fn application_version_rises_with_every_component() {
        assert_eq!(application_version("0.1.10").ok(), Some(110));
        assert_eq!(application_version("0.1.9").ok(), Some(109));
        assert_eq!(application_version("1.2.3").ok(), Some(10203));
        assert_eq!(application_version("0.0.0").ok(), Some(0));
    }

    #[test]
    fn application_version_rejects_what_is_not_major_minor_patch() {
        application_version("0.1").expect_err("missing patch is rejected");
        application_version("0.1.2.3").expect_err("fourth version component is rejected");
        application_version("0.1.10-rc1").expect_err("prerelease version is rejected");
        application_version("0.100.0").expect_err("minor must fit two digits");
        application_version("0.0.100").expect_err("patch must fit two digits");
        application_version("429497.0.0").expect_err("version must fit a u32");
    }
}
