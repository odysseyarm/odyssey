use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs};

use memory_spec::MemorySpec;

fn main() {
    let kdl_file = "memory-lite1.kdl";

    println!("cargo:info=Building netcore-bootloader using {}", kdl_file);
    println!("cargo:rerun-if-changed=../memory/{}", kdl_file);

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let memory_kdl_path = manifest_dir.join("../memory").join(kdl_file);

    let content = fs::read_to_string(&memory_kdl_path)
        .unwrap_or_else(|e| panic!("Failed to read {}: {}", kdl_file, e));

    let memoryspec = match MemorySpec::from_str(&content) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to parse {}: {}", kdl_file, e);
            std::process::exit(1);
        }
    };

    let regions = memoryspec.regions();

    let netcore_bootloader = &regions["netcore_flash"]["netcore_bootloader"];
    let netcore_primary = &regions["netcore_flash"]["netcore_primary"];
    let dfu_region = &regions["flash"]["dfu"];
    let netcore_ram = &regions["netcore_ram"];

    // The netcore sees the ICMSG buffers mirrored: the app core's RX buffer is
    // its TX buffer, and the PCD region with the DFU metadata lives there.
    let pcd_region = &regions["ram"]["high_ram"]["icmsg_rx"];

    // The DFU slot in app flash must be at least as large as ACTIVE. The last
    // page of the primary slot holds the state.
    let page_size: u64 = 4096;
    let active_len = netcore_primary.length().saturating_sub(page_size);
    let state_origin = netcore_primary.origin() + active_len;
    let state_len = page_size;

    let memory_x = format!(
        "\
MEMORY
{{
  FLASH : ORIGIN = {:#010x}, LENGTH = {}K
  ACTIVE : ORIGIN = {:#010x}, LENGTH = {:#06x}
  DFU : ORIGIN = {:#010x}, LENGTH = {:#06x}
  STATE : ORIGIN = {:#010x}, LENGTH = {:#06x}
  RAM : ORIGIN = {:#010x}, LENGTH = {}K
}}

__bootloader_active_start = {:#010x};
__bootloader_active_end = {:#010x};
__bootloader_dfu_start = {:#010x};
__bootloader_dfu_end = {:#010x};
__bootloader_state_start = {:#010x};
__bootloader_state_end = {:#010x};

__pcd_region_start = {:#010x};
__netboot_start = {:#010x};
__netboot_end = {:#010x};
",
        netcore_bootloader.origin(),
        netcore_bootloader.length() / 1024,
        netcore_primary.origin(),
        active_len,
        dfu_region.origin(),
        dfu_region.length(),
        state_origin,
        state_len,
        netcore_ram.origin(),
        netcore_ram.length() / 1024,
        netcore_primary.origin(),
        netcore_primary.origin() + active_len,
        dfu_region.origin(),
        dfu_region.origin() + dfu_region.length(),
        state_origin,
        state_origin + state_len,
        pcd_region.origin(),
        netcore_bootloader.origin(),
        netcore_bootloader.origin() + netcore_bootloader.length(),
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("memory.x"), memory_x)
        .unwrap_or_else(|e| panic!("Failed to write memory.x: {}", e));

    println!("cargo:rustc-link-search={}", out_dir.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    if env::var("CARGO_FEATURE_DEFMT").is_ok() {
        println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
    }
}
