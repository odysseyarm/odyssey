#[path = "../../crates/odyssey-version/src/build_stamp.rs"]
pub mod build_stamp;

#[path = "../marker-control-board/build_support.rs"]
mod build_support;

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    build_stamp::track_build_inputs(root);
    println!(
        "cargo:rustc-env=ODYSSEY_COMPONENT_VERSION={}",
        build_stamp::component_version_for(env!("CARGO_PKG_VERSION"), root)
    );
    build_support::build(true)
}
