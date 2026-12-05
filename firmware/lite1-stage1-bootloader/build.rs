use std::fmt::Write as _;
use std::path::PathBuf;
use std::str::FromStr;
use std::{env, fs};

use memory_spec::MemorySpec;
use sha2::{Digest, Sha256};

fn main() {
    println!("cargo:rerun-if-changed=../memory/memory-lite1.kdl");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let memory_kdl_path = manifest_dir.join("../memory/memory-lite1.kdl");

    let content = fs::read_to_string(&memory_kdl_path)
        .unwrap_or_else(|e| panic!("Failed to read memory-lite1.kdl: {}", e));

    let memoryspec = match MemorySpec::from_str(&content) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to parse memory-atslite.kdl: {}", e);
            std::process::exit(1);
        }
    };

    let regions = memoryspec.regions();

    let stage1_bootloader = &regions["flash"]["stage1_bootloader"];
    let stage2_bootloader = &regions["flash"]["stage2_bootloader"];
    let stage1_state = &regions["flash"]["stage1_state"];
    let dfu = &regions["flash"]["dfu"];
    let low_ram = &regions["ram"]["low_ram"];
    let netcore_bootloader = &regions["netcore_flash"]["netcore_bootloader"];

    // embassy-boot's partitions: ACTIVE is the stage2 bootloader, DFU holds a
    // stage2 update, STATE tracks the swap.
    if netcore_bootloader.origin() != 0x0100_0000 || netcore_bootloader.length() != 60 * 1024 {
        panic!("network bootloader region must be 60 KiB at 0x01000000");
    }
    let linker_symbols = memoryspec
        .render_symbols()
        .lines()
        .filter(|line| !line.starts_with("__bootloader_state_"))
        .collect::<Vec<_>>()
        .join("\n");
    let memory_x = format!(
        "\
MEMORY
{{
  FLASH              : ORIGIN = {:#010x}, LENGTH = {:#08x}
  ACTIVE             : ORIGIN = {:#010x}, LENGTH = {:#08x}
  DFU                : ORIGIN = {:#010x}, LENGTH = {:#08x}
  STATE              : ORIGIN = {:#010x}, LENGTH = {:#08x}
  NETCORE_BOOTLOADER : ORIGIN = {:#010x}, LENGTH = {:#08x}
  RAM                : ORIGIN = {:#010x}, LENGTH = {:#08x}
}}
_stext = ALIGN(ORIGIN(FLASH) + SIZEOF(.vector_table), 8);
__bootloader_active_start = ORIGIN(ACTIVE);
__bootloader_active_end = ORIGIN(ACTIVE) + LENGTH(ACTIVE);
__bootloader_state_start = ORIGIN(STATE);
__bootloader_state_end = ORIGIN(STATE) + LENGTH(STATE);
{}
",
        stage1_bootloader.origin(),
        stage1_bootloader.length(),
        stage2_bootloader.origin(),
        stage2_bootloader.length(),
        dfu.origin(),
        dfu.length(),
        stage1_state.origin(),
        stage1_state.length(),
        netcore_bootloader.origin(),
        netcore_bootloader.length(),
        low_ram.origin(),
        low_ram.length(),
        linker_symbols,
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("memory.x"), memory_x)
        .unwrap_or_else(|e| panic!("Failed to write memory.x: {}", e));
    const NETCORE_BOOTLOADER_SIZE: usize = 60 * 1024;
    println!("cargo:rerun-if-env-changed=ODYSSEY_NETCORE_BOOTLOADER");
    let netcore_path = env::var_os("ODYSSEY_NETCORE_BOOTLOADER")
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("ODYSSEY_NETCORE_BOOTLOADER must name raw netboot .bin"));
    println!("cargo:rerun-if-changed={}", netcore_path.display());
    let raw_netcore = fs::read(&netcore_path)
        .unwrap_or_else(|error| panic!("Failed to read {}: {error}", netcore_path.display()));
    if raw_netcore.is_empty() || raw_netcore.len() > NETCORE_BOOTLOADER_SIZE {
        panic!("network bootloader must be 1..=61440 bytes");
    }
    let mut padded_netcore = vec![0xff; NETCORE_BOOTLOADER_SIZE];
    padded_netcore[..raw_netcore.len()].copy_from_slice(&raw_netcore);
    let digest = Sha256::digest(&padded_netcore);
    let mut hash_source = String::from("pub(super) const NETCORE_BOOTLOADER_SHA256: [u8; 32] = [");
    let mut digest_hex = String::with_capacity(64);
    for byte in digest {
        write!(hash_source, "0x{byte:02x},").unwrap();
        write!(digest_hex, "{byte:02x}").unwrap();
    }
    hash_source.push_str("];\n");
    fs::write(out_dir.join("netcore_bootloader_hash.rs"), hash_source)
        .unwrap_or_else(|error| panic!("Failed to write netcore hash: {error}"));
    println!("cargo:rerun-if-env-changed=ODYSSEY_NETCORE_BOOTLOADER_HASH_OUT");
    let hash_output = env::var_os("ODYSSEY_NETCORE_BOOTLOADER_HASH_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| out_dir.join("stage1-netcore-bootloader.sha256"));
    if let Some(parent) = hash_output.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("Failed to create hash output directory: {error}"));
    }
    fs::write(hash_output, digest_hex)
        .unwrap_or_else(|error| panic!("Failed to write netcore hash sidecar: {error}"));
    let netcore_hash_section = "\
SECTIONS
{
  .netcore_bootloader_hash 0x7FD0 :
  {
    KEEP(*(.netcore_bootloader_hash))
  } > FLASH
  ASSERT(ADDR(.netcore_bootloader_hash) == 0x7FD0, \"netcore hash address changed\")
  ASSERT(SIZEOF(.netcore_bootloader_hash) == 32, \"netcore hash must be 32 bytes\")
  ASSERT(__ebss == ADDR(.bss) + SIZEOF(.bss), \"stage1 .bss end must match its RAM section\")
  ASSERT(__sheap == ADDR(.uninit) + SIZEOF(.uninit), \"stage1 heap must follow its RAM sections\")
  ASSERT(__ebss >= ORIGIN(RAM) && __ebss <= ORIGIN(RAM) + LENGTH(RAM), \"bss end must remain in RAM\")
}
INSERT AFTER .got;
";
    let hash_section_path = out_dir.join("netcore-hash.x");
    fs::write(&hash_section_path, netcore_hash_section)
        .unwrap_or_else(|e| panic!("Failed to write netcore hash linker script: {e}"));

    println!("cargo:rustc-link-search={}", out_dir.display());
    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!(
        "cargo:rustc-link-arg-bins=-T{}",
        hash_section_path.display()
    );
    if env::var("CARGO_FEATURE_DEFMT").is_ok() {
        println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
    }
}
