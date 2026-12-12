#[path = "../../crates/odyssey-version/src/build_stamp.rs"]
pub mod build_stamp;

use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs, io};

fn main() -> io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    build_stamp::track_build_inputs(root);
    println!(
        "cargo:rustc-env=ODYSSEY_COMPONENT_VERSION={}",
        build_stamp::component_version_for(env!("CARGO_PKG_VERSION"), root)
    );
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets manifest path"));
    let memory_path = manifest.join("../memory/memory-dongle.kdl");
    println!("cargo:rerun-if-changed={}", memory_path.display());
    let memory = fs::read_to_string(&memory_path)?;
    let spec = memory_spec::MemorySpec::from_str(&memory)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
    let regions = spec.regions();
    let flash = &regions["flash"];
    let stage = &flash["stage"];
    let state = &flash["stage_state"];
    let app = &flash["app_flash"];
    let ram = &regions["ram"]["app_ram"];
    assert_eq!(stage.origin(), flash["mbr"].end());
    assert_eq!(stage.end(), state.origin());
    assert_eq!(state.length(), 0x1000);
    assert_eq!(state.end(), app.origin());

    let mut script = String::from("MEMORY {\n");
    writeln!(
        script,
        "  FLASH : ORIGIN = {:#010x}, LENGTH = {:#x}",
        stage.origin(),
        stage.length(),
    )
    .expect("formatting into String cannot fail");
    writeln!(
        script,
        "  RAM : ORIGIN = {:#010x}, LENGTH = {:#x}",
        ram.origin(),
        ram.length()
    )
    .expect("formatting into String cannot fail");
    script.push_str("}\n");
    script.push_str(&spec.render_symbols());

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets build output directory"));
    fs::write(out.join("memory.x"), script)?;
    fs::write(
        out.join("layout.rs"),
        format!(
            "pub(crate) const APP_START: u32 = {:#x};\n\
             pub(crate) const APP_END: u32 = {:#x};\n\
             pub(crate) const STATE_START: u32 = {:#x};\n\
             pub(crate) const RAM_START: u32 = {:#x};\n\
             pub(crate) const RAM_END: u32 = {:#x};\n",
            app.origin(),
            app.end(),
            state.origin(),
            ram.origin(),
            ram.end()
        ),
    )?;
    fs::write(
        out.join("bootloader_info.x"),
        format!(
            "SECTIONS {{\n  .bootloader_info {:#010x} : {{ KEEP(*(.bootloader_info)) }} > FLASH\n}}\nINSERT AFTER .gnu.sgstubs;\n",
            bootloader_info::address(u32::try_from(stage.end()).expect("flash addresses fit u32"))
        ),
    )?;
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!("cargo:rustc-link-arg-bins=-Tbootloader_info.x");
    Ok(())
}
