//! Linker setup shared by the marker board application and bootloader build scripts.
//!
//! Checks the flash layout in `memory-marker-control-board.kdl`, then writes `memory.x`,
//! `layout.rs` and, for the bootloader, the `.bootloader_info` placement.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs, io};

pub(crate) fn build(bootloader: bool) -> io::Result<()> {
    let manifest = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets its manifest directory"),
    );
    let map = manifest.join("../memory/memory-marker-control-board.kdl");
    println!("cargo:rerun-if-changed={}", map.display());
    println!("cargo:rerun-if-changed=../marker-control-board/build_support.rs");
    let spec = memory_spec::MemorySpec::from_str(&fs::read_to_string(map)?)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let regions = spec.regions();
    let flash = &regions["flash"];
    let active = &flash["app_flash"];
    let dfu = &flash["dfu"];
    let state = &flash["bootloader_state"];
    let loader = &flash["bootloader"];
    let manufacturing = &flash["manufacturing"];
    let info = &flash["bootloader_info"];
    let bonds = &flash["owner_bonds"];
    let ram = &regions["ram"];
    assert_eq!(loader.origin(), flash.origin());
    assert_eq!(loader.end(), manufacturing.origin());
    assert_eq!(manufacturing.end(), info.origin());
    assert_eq!(info.end(), bonds.origin());
    assert_eq!(bonds.end(), state.origin());
    assert_eq!(bonds.length(), 8192);
    assert_eq!(state.end(), active.origin());
    assert_eq!(active.end(), dfu.origin());
    assert_eq!(dfu.end(), flash.end());
    assert_eq!(dfu.length(), active.length() + 4096);
    assert!(state.length() >= (2 + 4 * (active.length() / 4096)) * 4);
    for region in [loader, manufacturing, info, bonds, state, active, dfu] {
        assert_eq!(region.origin() % 4096, 0);
        assert_eq!(region.length() % 4096, 0);
    }
    let code = if bootloader { loader } else { active };
    let mut script = String::from("MEMORY {\n");
    for (name, region) in [("FLASH", code), ("RAM", ram)] {
        writeln!(
            script,
            "  {name} : ORIGIN = {:#x}, LENGTH = {:#x}",
            region.origin(),
            region.length()
        )
        .expect("formatting into String cannot fail");
    }
    if bootloader {
        writeln!(
            script,
            "  BOOT_INFO : ORIGIN = {:#x}, LENGTH = {:#x}",
            info.origin(),
            info.length()
        )
        .expect("formatting into String cannot fail");
    }
    script.push_str("}\n");
    script.push_str(&spec.render_symbols());
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets its build output directory"));
    fs::write(out.join("memory.x"), script)?;
    let mut layout = format!(
        "pub(crate) const ACTIVE_START: u32 = {:#x};\n\
         pub(crate) const ACTIVE_END: u32 = {:#x};\n\
         pub(crate) const RAM_START: u32 = {:#x};\n\
         pub(crate) const RAM_END: u32 = {:#x};\n",
        active.origin(),
        active.end(),
        ram.origin(),
        ram.end(),
    );
    if !bootloader {
        write!(
            layout,
            "const DFU_START: u32 = {:#x};\n\
             const DFU_LEN: u32 = {:#x};\n\
             /// Flash pages that hold the owner bond.\n\
             pub const OWNER_BONDS: core::ops::Range<u32> = {:#x}..{:#x};\n",
            dfu.origin(),
            dfu.length(),
            bonds.origin(),
            bonds.end(),
        )
        .expect("formatting into String cannot fail");
    }
    fs::write(out.join("layout.rs"), layout)?;
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    if bootloader {
        // Fixed-address record at the end of the bootloader region (see bootloader-info). It goes
        // after the last FLASH-loaded section of cortex-m-rt's link.x: lld wants load addresses
        // to rise in script order, and an earlier slot would also move the packing of .text.
        let info_address =
            bootloader_info::address(u32::try_from(info.end()).expect("flash addresses fit u32"));
        fs::write(
            out.join("bootloader_info.x"),
            format!(
                "SECTIONS {{\n  .bootloader_info {info_address:#010x} : {{ KEEP(*(.bootloader_info)) }} > BOOT_INFO\n}}\nINSERT AFTER .gnu.sgstubs;\n"
            ),
        )?;
        println!("cargo:rustc-link-arg-bins=-Tbootloader_info.x");
    } else if env::var_os("CARGO_FEATURE_DEV_BLE").is_some() {
        println!("cargo:rerun-if-changed=../better-ota/trial.x");
        println!("cargo:rustc-link-arg-bins=-T../better-ota/trial.x");
    }
    Ok(())
}
