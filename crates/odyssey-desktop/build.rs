fn main() {
    odyssey_version::track_build_inputs(std::path::Path::new(env!("CARGO_MANIFEST_DIR")));
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-env-changed=ODYSSEY_BUILD_VERSION");
    println!(
        "cargo:rustc-env=ODYSSEY_BUILD_VERSION={}",
        odyssey_version::version_for(
            env!("CARGO_PKG_VERSION"),
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        )
    );
    // The target, not `cfg!(windows)` (the host): the Windows exe is also cross-built from Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("icon.rc", embed_resource::NONE)
            .manifest_required()
            .expect("the icon resource must compile into the .exe");
    }
}
