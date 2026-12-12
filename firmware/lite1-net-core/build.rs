#[path = "../../crates/odyssey-version/src/build_stamp.rs"]
pub mod build_stamp;

use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs};

use memory_spec::MemorySpec;

fn main() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    build_stamp::track_build_inputs(root);
    println!(
        "cargo:rustc-env=ODYSSEY_COMPONENT_VERSION={}",
        build_stamp::component_version_for(env!("CARGO_PKG_VERSION"), root)
    );
    let kdl_file = "memory-lite1.kdl";

    println!("cargo:info=Building net-core using {}", kdl_file);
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

    let netcore_primary = &regions["netcore_flash"]["netcore_primary"];
    let dfu_region = &regions["flash"]["dfu"];
    let netcore_ram = &regions["netcore_ram"];

    // memory.kdl names the ICMsg buffers from the app core's side, so the net core
    // receives on icmsg_tx and transmits on icmsg_rx.
    let icmsg_rx = &regions["ram"]["high_ram"]["icmsg_tx"];
    let icmsg_tx = &regions["ram"]["high_ram"]["icmsg_rx"];

    let page_size: u64 = 4096;
    let active_len = netcore_primary.length().saturating_sub(page_size);
    let slot_header_len = 512;
    assert!(active_len > slot_header_len);
    let app_origin = netcore_primary.origin() + slot_header_len;
    let app_len = active_len - slot_header_len;
    let dfu_len = dfu_region.length();
    if dfu_len < active_len + page_size {
        eprintln!("DFU slot must be at least one page larger than active");
        std::process::exit(1);
    }
    let state_origin = netcore_primary.origin() + active_len;
    let state_len = page_size;

    let memory_x = format!(
        "\
MEMORY
{{
  FLASH : ORIGIN = {:#010x}, LENGTH = {:#06x}

  DFU : ORIGIN = {:#010x}, LENGTH = {:#06x}
  STATE : ORIGIN = {:#010x}, LENGTH = {:#06x}
  ICMSG_TX : ORIGIN = {:#010x}, LENGTH = {:#06x}
  ICMSG_RX : ORIGIN = {:#010x}, LENGTH = {:#06x}
  RAM : ORIGIN = {:#010x}, LENGTH = {}K
}}

__icmsg_tx_start = ORIGIN(ICMSG_TX);
__icmsg_tx_end = ORIGIN(ICMSG_TX) + LENGTH(ICMSG_TX);
__icmsg_rx_start = ORIGIN(ICMSG_RX);
__icmsg_rx_end = ORIGIN(ICMSG_RX) + LENGTH(ICMSG_RX);

__bootloader_active_start = ORIGIN(FLASH);
__bootloader_active_end = ORIGIN(FLASH) + LENGTH(FLASH);
__bootloader_slot_start = {:#010x};
__bootloader_slot_end = {:#010x};
__bootloader_dfu_start = ORIGIN(DFU);
__bootloader_dfu_end = ORIGIN(DFU) + LENGTH(DFU);
__bootloader_state_start = ORIGIN(STATE);
__bootloader_state_end = ORIGIN(STATE) + LENGTH(STATE);

ASSERT(ORIGIN(ICMSG_TX) + LENGTH(ICMSG_TX) <= ORIGIN(RAM), \"
ERROR: the RAM and ICMSG_TX regions are overlapping\");
ASSERT(ORIGIN(ICMSG_TX) + LENGTH(ICMSG_TX) <= ORIGIN(ICMSG_RX), \"
ERROR: the ICMSG_TX and ICMSG_RX regions are overlapping\");
",
        app_origin,
        app_len,
        dfu_region.origin(),
        dfu_region.length(),
        state_origin,
        state_len,
        icmsg_tx.origin(),
        icmsg_tx.length(),
        icmsg_rx.origin(),
        icmsg_rx.length(),
        netcore_ram.origin(),
        netcore_ram.length() / 1024,
        netcore_primary.origin(),
        netcore_primary.origin() + active_len,
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("memory.x"), memory_x)
        .unwrap_or_else(|e| panic!("Failed to write memory.x: {}", e));

    // embassy-boot locates the net-core partitions through these symbols.
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_active_start={:#x}",
        netcore_primary.origin() + slot_header_len
    );
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_active_end={:#x}",
        netcore_primary.origin() + active_len
    );
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_dfu_start={:#x}",
        dfu_region.origin()
    );
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_dfu_end={:#x}",
        dfu_region.origin() + dfu_region.length()
    );
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_state_start={:#x}",
        state_origin
    );
    println!(
        "cargo:rustc-link-arg-bins=--defsym=__bootloader_state_end={:#x}",
        state_origin + state_len
    );

    println!("cargo:rustc-link-search={}", out_dir.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
}
