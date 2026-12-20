//! Project-local `uniffi-bindgen`, built from this workspace's lock file so the generated bindings
//! match the `uniffi` version the SDK is compiled with.

fn main() {
    uniffi::uniffi_bindgen_main();
}
