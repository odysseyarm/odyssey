use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::{env, fs};

use memory_spec::MemorySpec;

fn main() {
    let memory =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets manifest directory"))
            .join("../../firmware/memory");
    let spec = read_map(&memory, "memory-dongle.kdl");
    let flash = &spec.regions()["flash"];
    let app = &flash["app_flash"];
    let stage = &flash["stage"];
    let bonds = &flash["bonds"];
    let ram = &spec.regions()["ram"]["app_ram"];
    let laird = read_map(&memory, "memory-dongle-laird.kdl");
    let laird = &laird.regions()["flash"]["bootloader"];
    let fanstel = read_map(&memory, "memory-dongle-fanstel.kdl");
    let fanstel = &fanstel.regions()["flash"]["bootloader"];
    let state = &flash["stage_state"];
    let page = state.length();
    assert!(page.is_power_of_two());
    assert_eq!(stage.end(), state.origin());
    assert_eq!(state.end(), app.origin());
    assert_eq!(app.end(), bonds.origin());
    assert!(bonds.end() <= laird.origin() && bonds.end() <= fanstel.origin());
    assert!(laird.end() <= flash.end() && fanstel.end() <= flash.end());
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets output directory"));
    let mut layout_source = String::new();
    for (name, value) in [
        ("APP_ORIGIN", app.origin()),
        ("APPLICATION_SIZE", app.length()),
        ("STAGE_ORIGIN", stage.origin()),
        ("STAGE_SIZE", stage.length()),
        ("RAM_ORIGIN", ram.origin()),
        ("RAM_END", ram.end()),
        ("FLASH_PAGE", page),
        ("BONDS_ORIGIN", bonds.origin()),
        ("LAIRD_START", laird.origin()),
        ("FANSTEL_START", fanstel.origin()),
    ] {
        writeln!(layout_source, "pub(super) const {name}: u32 = {value:#x};")
            .expect("write dongle layout constant");
    }
    fs::write(out.join("dongle_layout.rs"), layout_source).expect("write generated dongle layout");
}

fn read_map(directory: &Path, name: &str) -> MemorySpec {
    let path = directory.join(name);
    println!("cargo:rerun-if-changed={}", path.display());
    let text = fs::read_to_string(path).expect("dongle memory map is present");
    MemorySpec::from_str(&text).expect("dongle memory map is valid")
}
