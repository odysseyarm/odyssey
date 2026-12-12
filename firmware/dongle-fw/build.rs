#![allow(
    dead_code_pub_in_binary,
    reason = "app build scripts use only part of the shared stamp helpers"
)]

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
        "cargo:rustc-env=ODYSSEY_BUILD_VERSION={}",
        build_stamp::version_for(env!("CARGO_PKG_VERSION"), root)
    );
    let board = env::var("BOARD").unwrap_or_else(|_| "dongle".to_string());
    let memory_path = if board == "dk" {
        PathBuf::from(format!("memory-{board}.kdl"))
    } else {
        PathBuf::from(format!("../memory/memory-{board}.kdl"))
    };
    println!("cargo:rerun-if-changed={}", memory_path.display());
    println!("cargo:rerun-if-env-changed=BOARD");
    // Reruns on source or HEAD changes only. A dirty edit elsewhere can leave a stale string.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-env-changed=GIT_DESCRIBE");
    // A build outside a checkout (the Nix package) names its commit here.
    let describe = env::var("GIT_DESCRIBE")
        .ok()
        .filter(|describe| !describe.is_empty())
        .unwrap_or_else(|| {
            std::process::Command::new("git")
                .args(["describe", "--always", "--dirty"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map_or_else(|| "unknown".to_owned(), |s| s.trim().to_owned())
        });
    println!("cargo:rustc-env=GIT_DESCRIBE={describe}");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let memory_kdl_path = manifest_dir.join(&memory_path);
    let memory_file = memory_path.display().to_string();
    let content = fs::read_to_string(&memory_kdl_path).unwrap_or_else(|e| {
        panic!(
            "Failed to read {}: {}. Set CARGO_CFG_BOARD=dk or CARGO_CFG_BOARD=dongle",
            memory_file, e
        )
    });

    let memoryspec = match MemorySpec::from_str(&content) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("Failed to parse memory.kdl: {}", e);
            std::process::exit(1);
        }
    };

    let regions = memoryspec.regions();
    let symbols = memoryspec.render_symbols();

    println!("cargo:rustc-check-cfg=cfg(dongle_stage)");
    if regions["flash"].get("stage_state").is_some() {
        println!("cargo:rustc-cfg=dongle_stage");
    }

    let app_flash = &regions["flash"]["app_flash"];
    let app_ram = &regions["ram"]["app_ram"];

    let memory_x = format!(
        "\
MEMORY
{{
  FLASH : ORIGIN = {:#010x}, LENGTH = {:#08x}
  RAM   : ORIGIN = {:#010x}, LENGTH = {:#08x}
}}

{symbols}",
        app_flash.origin(),
        app_flash.length(),
        app_ram.origin(),
        app_ram.length(),
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let gen_mem = out_dir.join("memory.x");
    fs::write(&gen_mem, memory_x).expect("write memory.x");

    println!("cargo:rustc-link-search={}", out_dir.display());

    println!("cargo:rustc-link-arg-bins=--nmagic");
    println!("cargo:rustc-link-arg-bins=-Tlink.x");
    println!("cargo:rustc-link-arg-bins=-Tdefmt.x");
}
