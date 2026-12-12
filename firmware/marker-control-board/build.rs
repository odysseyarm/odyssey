#![allow(
    dead_code_pub_in_binary,
    reason = "app build scripts use only part of the shared stamp helpers"
)]

#[path = "../../crates/odyssey-version/src/build_stamp.rs"]
pub mod build_stamp;

mod build_support;

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    build_stamp::track_build_inputs(root);
    println!(
        "cargo:rustc-env=ODYSSEY_BUILD_VERSION={}",
        build_stamp::version_for(env!("CARGO_PKG_VERSION"), root)
    );
    build_support::build(false)
}
