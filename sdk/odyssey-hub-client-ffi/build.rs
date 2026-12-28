#![expect(unsafe_code, reason = "Rust 2024 environment mutation requires unsafe")]
use std::path::Path;
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in [
        "src",
        "include",
        "Cargo.toml",
        "Cargo.lock",
        "../../crates/odyssey-hub-common/src",
        "../../crates/odyssey-hub-common/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }

    // cbindgen probes rustc for target cfg info via a raw `rustc` invocation
    // that doesn't pass `--target`, so it always resolves to the host. Under
    // cargo-xwin, CARGO_ENCODED_RUSTFLAGS/RUSTFLAGS carry the cross target's
    // linker flags (e.g. -C linker-flavor=lld-link), which that host-mode
    // probe then applies against the host toolchain and fails. Header
    // generation never needs to link anything, so drop them.
    // SAFETY: The build script is still single-threaded, before cbindgen starts.
    unsafe { env::remove_var("CARGO_ENCODED_RUSTFLAGS") };
    // SAFETY: No threads have been started since the previous environment edit.
    unsafe { env::remove_var("RUSTFLAGS") };

    let crate_dir = env::var("CARGO_MANIFEST_DIR")?;
    build_c(&crate_dir)?;

    Ok(())
}

fn build_c(crate_dir: &str) -> Result<(), Box<dyn std::error::Error>> {
    let [major, minor, patch] = ["MAJOR", "MINOR", "PATCH"]
        .map(|part| env::var(format!("CARGO_PKG_VERSION_{part}")).unwrap_or_default());
    let version = format!(
        "\n/** The version of this header, for `rt_init`. */\n\
         #define OHC_VERSION (({major} << 16) | ({minor} << 8) | {patch})"
    );

    let export = cbindgen::ExportConfig {
        // cbindgen's name for `AccessoryType::ALL` in `odyssey-hub-common`, whose enum isn't the
        // one in the header.
        exclude: vec!["ALLAccessoryType".to_owned()],
        ..Default::default()
    };

    let config = cbindgen::Config {
        language: cbindgen::Language::C,
        cpp_compat: true,
        after_includes: Some(version.clone()),
        export: export.clone(),
        enumeration: cbindgen::EnumConfig {
            prefix_with_name: true,
            rename_variants: cbindgen::RenameRule::ScreamingSnakeCase,
            ..Default::default()
        },
        macro_expansion: cbindgen::MacroExpansionConfig { bitflags: true },
        ..Default::default()
    };

    cbindgen::Builder::new()
        .with_crate(crate_dir)
        .with_config(config)
        .with_include_guard("OHC_H")
        .with_item_prefix("ohc_")
        .with_parse_deps(true)
        .with_parse_include(&["odyssey-hub-common"])
        .generate()?
        .write_to_file(Path::new(crate_dir).join("generated/include/ohc.h"));

    let config = cbindgen::Config {
        language: cbindgen::Language::Cxx,
        cpp_compat: true,
        enumeration: cbindgen::EnumConfig {
            rename_variants: cbindgen::RenameRule::ScreamingSnakeCase,
            ..Default::default()
        },
        macro_expansion: cbindgen::MacroExpansionConfig { bitflags: true },
        after_includes: Some(version),
        export,
        ..Default::default()
    };

    cbindgen::Builder::new()
        .with_crate(crate_dir)
        .with_config(config)
        .with_namespace("ohc")
        .with_include_guard("OHC_H")
        .with_parse_deps(true)
        .with_parse_include(&["odyssey-hub-common"])
        .generate()?
        .write_to_file(Path::new(crate_dir).join("generated/include/ohc.hpp"));

    let src_include = Path::new(crate_dir).join("include");
    let dst_include = Path::new(crate_dir).join("generated/include");

    for entry in fs::read_dir(&src_include)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            let dest_path = dst_include.join(entry.file_name());
            fs::copy(&path, &dest_path)?;
        }
    }

    Ok(())
}
