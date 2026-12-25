//! Factory images of the nRF5340 ATS Lite boards: merged Intel HEX with stage1, the net-core
//! bootloader, stage2, both application banks and the net core at their flash regions.
//!
//! Lite1 images go in as integrity-header containers. The legacy ATS Lite keeps its payloads
//! raw, without the DFU header.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use eros::Context as _;
use firmware_image::{Component, DFU_HEADER_LEN, DfuVerifier, dfu_header};
use sha2::{Digest as _, Sha256};

use super::{hex_bytes, write_hex};

const SLOT_PREFIX: usize = 512;

#[derive(clap::Args)]
pub(crate) struct AssembleLite1Args {
    /// Raw stage1 Intel HEX artifact.
    #[arg(long)]
    stage1: PathBuf,
    /// Raw network-core bootloader binary bound to stage1's embedded hash.
    #[arg(long)]
    netboot: PathBuf,
    /// Stage1 build's lowercase SHA-256 sidecar for the padded netboot region.
    #[arg(long)]
    stage1_netboot_hash: PathBuf,
    #[arg(long)]
    stage2: PathBuf,
    #[arg(long)]
    app_a: PathBuf,
    #[arg(long)]
    app_b: PathBuf,
    #[arg(long)]
    net_core: PathBuf,
    /// Output merged Intel HEX.
    #[arg(long)]
    output: PathBuf,
    /// Output component/SHA256 provenance text.
    #[arg(long)]
    trace: PathBuf,
}

fn lite1_memory() -> eros::Result<memory_spec::MemorySpec> {
    let path = crate::cmd::root().join("firmware/memory/memory-lite1.kdl");
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    text.parse::<memory_spec::MemorySpec>()
        .map_err(|error| eros::error!("invalid lite1 memory layout: {error}"))
}

pub(crate) fn assemble_lite1(args: &AssembleLite1Args) -> eros::Result<()> {
    let spec = lite1_memory()?;
    let regions = spec.regions();
    let flash = regions
        .get("flash")
        .context("memory map lacks flash regions")?;
    let net_flash = regions
        .get("netcore_flash")
        .context("memory map lacks netcore_flash regions")?;
    let stage1_region = region(flash, "stage1_bootloader")?;
    let stage2_region = region(flash, "stage2_bootloader")?;
    let app_a_region = region(flash, "app_bank_a")?;
    let app_b_region = region(flash, "app_bank_b")?;
    let netboot_region = region(net_flash, "netcore_bootloader")?;
    let netcore_region = region(net_flash, "netcore_primary")?;
    let mut bytes = BTreeMap::new();
    let mut trace = String::new();
    let stage1_hex = fs::read_to_string(&args.stage1)
        .with_context(|| format!("could not read Intel HEX {}", args.stage1.display()))?;
    insert_hex(&mut bytes, stage1_region, &stage1_hex)?;
    trace_line(&mut trace, "lite1-stage1-hex", stage1_hex.as_bytes());
    let netboot = fs::read(&args.netboot)
        .with_context(|| format!("could not read {}", args.netboot.display()))?;
    let netboot_padded = insert_padded(&mut bytes, netboot_region, &netboot)?;
    let expected_hash = fs::read_to_string(&args.stage1_netboot_hash)
        .with_context(|| format!("could not read {}", args.stage1_netboot_hash.display()))?;
    let padded_hash = hex::encode(Sha256::digest(&netboot_padded));
    if expected_hash.trim() != padded_hash {
        eros::bail!("stage1 hash sidecar does not match assembler's padded netboot image");
    }
    let digest_bytes = hex::decode(&padded_hash).context("padded netboot hash is not hex")?;
    let digest_start = stage1_region
        .end()
        .checked_sub(48)
        .context("stage1 region too small for embedded network bootloader hash")?;
    for (offset, byte) in digest_bytes.iter().enumerate() {
        let address =
            u32::try_from(digest_start + u64::try_from(offset).context("hash offset exceeds u64")?)
                .context("stage1 hash address exceeds u32")?;
        if bytes.get(&address) != Some(byte) {
            eros::bail!("stage1 HEX embedded hash does not match padded netboot image");
        }
    }
    trace_line(&mut trace, "lite1-netcore-bootloader-raw", &netboot);
    trace_line(
        &mut trace,
        "lite1-netcore-bootloader-padded",
        &netboot_padded,
    );
    for (path, slot, component) in [
        (
            &args.stage2,
            stage2_region,
            Component::Lite1SecureBootloader,
        ),
        (&args.app_a, app_a_region, Component::Lite1SecureApp),
        (&args.app_b, app_b_region, Component::Lite1SecureApp),
        (
            &args.net_core,
            netcore_region,
            Component::Lite1SecureNetCore,
        ),
    ] {
        let container =
            fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        let capacity = if component == Component::Lite1SecureNetCore {
            netcore_region
                .length()
                .checked_sub(4096)
                .context("netcore primary lacks its state page")?
        } else {
            slot.length()
        };
        let payload = insert_unsigned(&mut bytes, slot, &container, component, capacity)?;
        trace_line(&mut trace, component_name(component), payload);
    }
    // Factory stage2 starts confirmed rather than inheriting erased update state.
    insert_raw(&mut bytes, region(flash, "stage1_state")?, &[0xd0; 4])?;
    fs::write(&args.output, write_hex(&bytes))
        .with_context(|| format!("could not write {}", args.output.display()))?;
    fs::write(&args.trace, trace)
        .with_context(|| format!("could not write {}", args.trace.display()))?;
    Ok(())
}
/// Writes `build/<merged>` from this checkout's build, wrapping each `.bin` in
/// an unsigned integrity-header container.
pub(super) fn assemble_local_lite1(build_dir: &Path, merged: &str) -> eros::Result<()> {
    let read = |name: &str| {
        fs::read(build_dir.join(name)).with_context(|| format!("could not read build/{name}"))
    };
    let (stage2, app_a, app_b, net_core) = (
        read("stage2-bootloader.bin")?,
        read("app-a.bin")?,
        read("app-b.bin")?,
        read("net-core.bin")?,
    );
    assemble_lite1_containers(
        build_dir,
        [
            (
                "stage2-bootloader",
                &*stage2,
                Component::Lite1SecureBootloader,
            ),
            ("app-a", &app_a, Component::Lite1SecureApp),
            ("app-b", &app_b, Component::Lite1SecureApp),
            ("net-core", &net_core, Component::Lite1SecureNetCore),
        ],
        merged,
    )
}

/// Writes `build/<output>` with only the two application banks of this checkout's build, each
/// with the integrity header stage2 checks before it boots the bank.
pub(super) fn assemble_local_apps(build_dir: &Path, output: &str) -> eros::Result<()> {
    let read = |name: &str| {
        fs::read(build_dir.join(name)).with_context(|| format!("could not read build/{name}"))
    };
    let bytes = app_banks(&read("app-a.bin")?, &read("app-b.bin")?)?;
    fs::write(build_dir.join(output), write_hex(&bytes))
        .with_context(|| format!("could not write build/{output}"))?;
    Ok(())
}

fn app_banks(app_a: &[u8], app_b: &[u8]) -> eros::Result<BTreeMap<u32, u8>> {
    let spec = lite1_memory()?;
    let flash = &spec.regions()["flash"];
    let component = Component::Lite1SecureApp;
    let mut bytes = BTreeMap::new();
    for (name, image) in [("app_bank_a", app_a), ("app_bank_b", app_b)] {
        let bank = region(flash, name)?;
        let container = container(component, image)?;
        insert_unsigned(&mut bytes, bank, &container, component, bank.length())?;
    }
    Ok(bytes)
}

/// `image` behind its unsigned integrity header.
fn container(component: Component, image: &[u8]) -> eros::Result<Vec<u8>> {
    let header = dfu_header(
        component,
        u32::try_from(image.len()).context("image exceeds DFU size field")?,
        &Sha256::digest(image).into(),
    );
    Ok([header.as_slice(), image].concat())
}

/// Writes `local-<key>.dfu` containers for the four Lite1 images and merges them
/// with stage1 and the net-core bootloader into `merged`.
fn assemble_lite1_containers(
    build_dir: &Path,
    images: [(&str, &[u8], Component); 4],
    merged: &str,
) -> eros::Result<()> {
    for (key, image, component) in images {
        fs::write(
            build_dir.join(format!("local-{key}.dfu")),
            container(component, image)?,
        )
        .context("could not write unsigned image container")?;
    }
    let dfu = |key: &str| build_dir.join(format!("local-{key}.dfu"));
    assemble_lite1(&AssembleLite1Args {
        stage1: build_dir.join("stage1-bootloader.hex"),
        stage1_netboot_hash: build_dir.join("stage1-netcore-bootloader.sha256"),
        netboot: build_dir.join("netcore-bootloader.bin"),
        stage2: dfu("stage2-bootloader"),
        app_a: dfu("app-a"),
        app_b: dfu("app-b"),
        net_core: dfu("net-core"),
        output: build_dir.join(merged),
        trace: build_dir.join(merged).with_extension("trace"),
    })
}

pub(super) fn region<'a>(
    regions: &'a memory_spec::Regions,
    name: &str,
) -> eros::Result<&'a memory_spec::Regions> {
    Ok(regions
        .get(name)
        .with_context(|| format!("memory map lacks region {name}"))?)
}

pub(super) fn address(region: &memory_spec::Regions) -> eros::Result<u32> {
    Ok(u32::try_from(region.origin()).context("memory region address exceeds u32")?)
}

fn insert_hex(
    bytes: &mut BTreeMap<u32, u8>,
    region: &memory_spec::Regions,
    hex: &str,
) -> eros::Result<()> {
    let start = region.origin();
    let end = region.end();
    for (address, byte) in hex_bytes(hex)? {
        if u64::from(address) < start || u64::from(address) >= end {
            eros::bail!("HEX contains byte outside its region at {address:#010x}");
        }
        if bytes.insert(address, byte).is_some() {
            eros::bail!("overlapping firmware bytes at {address:#010x}");
        }
    }
    Ok(())
}
fn insert_raw(
    bytes: &mut BTreeMap<u32, u8>,
    region: &memory_spec::Regions,
    data: &[u8],
) -> eros::Result<()> {
    if data.len() as u64 > region.length() {
        eros::bail!("raw image exceeds configured memory region");
    }
    for (offset, byte) in data.iter().copied().enumerate() {
        insert_byte(bytes, address(region)?, offset, byte)?;
    }
    Ok(())
}

fn insert_padded(
    bytes: &mut BTreeMap<u32, u8>,
    region: &memory_spec::Regions,
    data: &[u8],
) -> eros::Result<Vec<u8>> {
    let length =
        usize::try_from(region.length()).context("network bootloader region exceeds usize")?;
    if data.len() > length || length != 60 * 1024 {
        eros::bail!("netcore bootloader must fit configured 60 KiB region");
    }
    let mut padded = vec![0xff; length];
    padded[..data.len()].copy_from_slice(data);
    insert_raw(bytes, region, &padded)?;
    Ok(padded)
}

fn trace_line(trace: &mut String, component: &str, image: &[u8]) {
    use std::fmt::Write as _;
    writeln!(trace, "{component}\t{}", hex::encode(Sha256::digest(image)))
        .expect("writing to String cannot fail");
}

fn insert_unsigned<'a>(
    bytes: &mut BTreeMap<u32, u8>,
    region: &memory_spec::Regions,
    container: &'a [u8],
    component: Component,
    capacity: u64,
) -> eros::Result<&'a [u8]> {
    if container.len() < DFU_HEADER_LEN {
        eros::bail!(
            "{} container is shorter than header",
            component_name(component)
        );
    }
    let header = &container[..DFU_HEADER_LEN];
    let payload = &container[DFU_HEADER_LEN..];
    let mut verifier =
        DfuVerifier::new(component, header).context("invalid or wrong-role image header")?;
    verifier
        .update(payload)
        .context("payload exceeds declared size")?;
    verifier
        .finish()
        .context("payload size or SHA-256 mismatch")?;
    let occupied = SLOT_PREFIX
        .checked_add(payload.len())
        .context("slot length overflow")?;
    if occupied as u64 > capacity || occupied as u64 > region.length() {
        eros::bail!(
            "{} image exceeds configured slot",
            component_name(component)
        );
    }
    let base = address(region)?;
    for (offset, byte) in header.iter().copied().enumerate() {
        insert_byte(bytes, base, offset, byte)?;
    }
    for offset in DFU_HEADER_LEN..SLOT_PREFIX {
        insert_byte(bytes, base, offset, 0xff)?;
    }
    for (offset, byte) in payload.iter().copied().enumerate() {
        insert_byte(bytes, base, SLOT_PREFIX + offset, byte)?;
    }
    Ok(payload)
}

fn insert_byte(
    bytes: &mut BTreeMap<u32, u8>,
    base: u32,
    offset: usize,
    byte: u8,
) -> eros::Result<()> {
    let address = base
        .checked_add(u32::try_from(offset).context("firmware offset exceeds u32")?)
        .context("firmware address overflow")?;
    if bytes.insert(address, byte).is_some() {
        eros::bail!("overlapping firmware bytes at {address:#010x}");
    }
    Ok(())
}

fn component_name(component: Component) -> &'static str {
    match component {
        Component::Lite1SecureApp => "lite1-app",
        Component::Lite1SecureNetCore => "lite1-netcore",
        Component::Lite1SecureBootloader => "lite1-stage2",
        _ => "unexpected-component",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage2_accepts_both_banks_of_an_application_only_image() {
        let spec = lite1_memory().unwrap();
        let flash = &spec.regions()["flash"];
        let banks = ["app_bank_a", "app_bank_b"].map(|name| region(flash, name).unwrap());
        // Two vector table words (stack pointer, then a reset handler in the image) and code.
        let images = banks.map(|bank| {
            let reset = address(bank).unwrap() + SLOT_PREFIX as u32 + 8 + 1;
            [
                &0x2000_4000_u32.to_le_bytes()[..],
                &reset.to_le_bytes(),
                &[0xaa; 1000],
            ]
            .concat()
        });
        let [app_a, app_b] = &images;
        let mut bytes = app_banks(app_a, app_b).unwrap();
        for bank in banks {
            let mut slot = vec![0xff; bank.length() as usize];
            let start = address(bank).unwrap();
            for (offset, byte) in slot.iter_mut().enumerate() {
                if let Some(programmed) = bytes.remove(&(start + offset as u32)) {
                    *byte = programmed;
                }
            }
            lite1_boot::verify_slot(&slot, start, Component::Lite1SecureApp).unwrap();
        }
        assert!(bytes.is_empty(), "programs flash outside the banks");
    }

    #[test]
    fn factory_slot_preserves_header_padding_and_payload() {
        let spec = "regions {\nslot origin=0x8000 length=\"1K\"\n}"
            .parse::<memory_spec::MemorySpec>()
            .unwrap();
        let regions = spec.regions();
        let slot = regions.get("slot").unwrap();
        let payload = b"firmware payload";
        let hash: [u8; 32] = Sha256::digest(payload).into();
        let header = dfu_header(
            Component::Lite1SecureBootloader,
            payload.len() as u32,
            &hash,
        );
        let mut container = [header.as_slice(), payload].concat();
        let mut bytes = BTreeMap::new();
        let packed_payload = insert_unsigned(
            &mut bytes,
            slot,
            &container,
            Component::Lite1SecureBootloader,
            1024,
        )
        .unwrap();
        assert_eq!(packed_payload, payload);
        let packed: Vec<_> = bytes.into_values().collect();
        assert_eq!(&packed[..DFU_HEADER_LEN], &header);
        assert!(packed[DFU_HEADER_LEN..512].iter().all(|byte| *byte == 0xff));
        assert_eq!(&packed[512..], payload);
        insert_unsigned(
            &mut BTreeMap::new(),
            slot,
            &container,
            Component::Lite1SecureApp,
            1024,
        )
        .unwrap_err();
        *container.last_mut().unwrap() ^= 1;
        insert_unsigned(
            &mut BTreeMap::new(),
            slot,
            &container,
            Component::Lite1SecureBootloader,
            1024,
        )
        .unwrap_err();
    }
}
