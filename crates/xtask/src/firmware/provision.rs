//! Back up and provision Lite1 and marker boards over SWD.
//!
//! Order matters on the nRF5340: recover the network core before the
//! application core (probe-rs cannot unlock a held network core; nrfjprog can),
//! then program each core with its own image. Debug lock is deliberately out of
//! scope: it is irreversible and gets its own confirmed step after this image has
//! booted.

use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::Command;

use eros::Context as _;
use firmware_image::manufacturing::{Product, RECORD_LEN, Record};

use super::modern::{address, region};
use super::{hex_bytes, write_hex};

/// nRF5340 FICR INFO.PART.
const FICR_PART: u32 = 0x00FF_020C;
/// UICR words that keep each access port open: APPROTECT, SECUREAPPROTECT and
/// the network core's APPROTECT. Production locking is a separate later step.
const APPROTECT_WORDS: [u32; 3] = [0x00FF_8000, 0x00FF_801C, 0x01FF_8000];
const APPROTECT_DISABLED: u32 = 0x50FA_50FA;

#[derive(clap::Args)]
pub(crate) struct ProvisionArgs {
    /// Assembled image from `assemble-lite1`.
    #[arg(long)]
    image: PathBuf,
    /// Directory for pre-erase backup of both cores. Must not exist yet.
    #[arg(long)]
    backup_dir: PathBuf,
    /// Carry the unit's settings page over from the backup.
    #[arg(long)]
    keep_settings: bool,
    #[command(flatten)]
    manufacturing: ManufacturingArgs,
}

#[derive(clap::Args)]
pub(crate) struct MarkerProvisionArgs {
    /// Assembled marker image.
    #[arg(long)]
    image: PathBuf,
    /// Directory for pre-erase backup. Must not exist yet.
    #[arg(long)]
    backup_dir: PathBuf,
    #[command(flatten)]
    manufacturing: ManufacturingArgs,
}

#[derive(clap::Args, Default)]
pub(crate) struct ManufacturingArgs {
    /// Unit serial: 1-64 uppercase ASCII letters, digits, or hyphens.
    #[arg(long, requires_all = ["revision", "batch", "date"])]
    serial: Option<String>,
    /// Hardware revision: 1-8 ASCII letters, digits, hyphens, periods, or underscores.
    #[arg(long, requires_all = ["serial", "batch", "date"])]
    revision: Option<String>,
    /// Manufacturing batch: 1-16 ASCII letters, digits, hyphens, periods, or underscores.
    #[arg(long, requires_all = ["serial", "revision", "date"])]
    batch: Option<String>,
    /// Manufacturing date in YYYY-MM-DD form.
    #[arg(long, requires_all = ["serial", "revision", "batch"])]
    date: Option<String>,
    /// Replace an existing manufacturing identity with supplied values.
    #[arg(long, requires = "serial")]
    replace_manufacturing: bool,
}

pub(crate) fn provision_marker_control_board(args: &MarkerProvisionArgs) -> eros::Result<()> {
    let layout = marker_layout()?;
    let image = fs::read_to_string(&args.image)
        .with_context(|| format!("could not read {}", args.image.display()))?;
    let image = hex_bytes(&image)?;
    check_marker_image(&image, &layout)?;
    for start in [layout.loader.start, layout.app.start] {
        if !image.iter().any(|&(address, _)| address == start) {
            eros::bail!("expected merged marker bootloader and application at {start:#x}");
        }
    }
    let ids = nrfjprog_output_family("NRF52", &["--ids"])?;
    if ids.lines().filter(|line| !line.trim().is_empty()).count() != 1 {
        eros::bail!("connect exactly one J-Link; found:\n{ids}");
    }
    let part = read_word_family("NRF52", 0x1000_0100)?;
    if part != 0x52833 {
        eros::bail!("target reports part {part:#x}, not an nRF52833");
    }
    create_backup_dir(&args.backup_dir)?;
    let backup_path = args.backup_dir.join("marker.hex");
    nrfjprog_family("NRF52", &["--readcode", path(&backup_path)?])?;
    let backup = hex_bytes(&fs::read_to_string(&backup_path)?)?;
    let record = manufacturing_record(
        Product::Marker,
        &backup,
        layout.manufacturing.start,
        &args.manufacturing,
    )?;
    let mut bytes: BTreeMap<u32, u8> = image.into_iter().collect();
    if let Some(record) = &record {
        for (offset, byte) in record.as_bytes().iter().copied().enumerate() {
            bytes.insert(layout.manufacturing.start + offset as u32, byte);
        }
    }
    let program_path = args.backup_dir.join("provision-marker.hex");
    fs::write(&program_path, write_hex(&bytes))?;
    nrfjprog_family(
        "NRF52",
        &["--erasepage", &format!("{:#010x}", layout.state)],
    )?;
    nrfjprog_family(
        "NRF52",
        &[
            "--program",
            path(&program_path)?,
            "--verify",
            "--sectorerase",
        ],
    )?;
    match &record {
        Some(record) => println!("Verified marker manufacturing serial {}", record.serial()),
        None => println!("Verified marker image; manufacturing record unchanged"),
    }
    nrfjprog_family("NRF52", &["--reset"])?;
    println!("Backup in {}", args.backup_dir.display());
    Ok(())
}

struct MarkerLayout {
    loader: Range<u32>,
    manufacturing: Range<u32>,
    info: Range<u32>,
    app: Range<u32>,
    state: u32,
}

fn marker_layout() -> eros::Result<MarkerLayout> {
    let path = crate::cmd::root().join("firmware/memory/memory-marker-control-board.kdl");
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let spec = text
        .parse::<memory_spec::MemorySpec>()
        .map_err(|error| eros::error!("invalid marker memory layout: {error}"))?;
    let flash = spec
        .regions()
        .get("flash")
        .context("marker memory map lacks flash regions")?;
    Ok(MarkerLayout {
        loader: region_range(region(flash, "bootloader")?)?,
        manufacturing: region_range(region(flash, "manufacturing")?)?,
        info: region_range(region(flash, "bootloader_info")?)?,
        app: region_range(region(flash, "app_flash")?)?,
        state: address(region(flash, "bootloader_state")?)?,
    })
}

fn region_range(region: &memory_spec::Regions) -> eros::Result<Range<u32>> {
    let start = address(region)?;
    let end = start
        .checked_add(u32::try_from(region.length()).context("memory region length exceeds u32")?)
        .context("memory region address overflow")?;
    Ok(start..end)
}

fn check_marker_image(image: &[(u32, u8)], layout: &MarkerLayout) -> eros::Result<()> {
    for (address, _) in image {
        if !layout.loader.contains(address)
            && !layout.info.contains(address)
            && !layout.app.contains(address)
        {
            eros::bail!(
                "image writes outside marker bootloader and application at {address:#010x}"
            );
        }
    }
    Ok(())
}

fn create_backup_dir(path: &Path) -> eros::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
    dir.create(path)
        .with_context(|| format!("backup directory {} must not exist", path.display()))?;
    Ok(())
}
pub(super) fn validate_developer_image(
    board: &super::board::Board,
    path: &Path,
) -> eros::Result<()> {
    let product = match board.name {
        "lite1" => Product::Lite1,
        "marker-control-board" => Product::Marker,
        _ => return Ok(()),
    };
    let image =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    let image = hex_bytes(&image)?;
    match product {
        Product::Lite1 => {
            let (settings, manufacturing, _) = layout()?;
            check_image_ranges(&image, &settings, &manufacturing)
        }
        Product::Marker => check_marker_image(&image, &marker_layout()?),
    }
}

pub(crate) fn provision_lite1(args: &ProvisionArgs) -> eros::Result<()> {
    let (settings, manufacturing, net_flash) = layout()?;
    let image = fs::read_to_string(&args.image)
        .with_context(|| format!("could not read {}", args.image.display()))?;
    let image = hex_bytes(&image)?;
    check_image_ranges(&image, &settings, &manufacturing)?;
    if !image.iter().any(|&(address, _)| address == 0)
        || !image.iter().any(|&(address, _)| address == net_flash)
    {
        eros::bail!("expected an assembled Lite1 image with both cores");
    }

    let ids = nrfjprog_output(&["--ids"])?;
    if ids.lines().filter(|line| !line.trim().is_empty()).count() != 1 {
        eros::bail!("connect exactly one J-Link; found:\n{ids}");
    }
    let part = read_word(FICR_PART)?;
    if part != 0x5340 {
        eros::bail!("target reports part {part:#x}, not an nRF5340");
    }

    create_backup_dir(&args.backup_dir)?;
    let app_backup = args.backup_dir.join("app.hex");
    let net_backup = args.backup_dir.join("net.hex");
    nrfjprog(&["--readcode", path(&app_backup)?, "--readuicr"])
        .context("app-core backup failed; a protected unit needs a manual recover")?;
    nrfjprog(&[
        "--coprocessor",
        "CP_NETWORK",
        "--readcode",
        path(&net_backup)?,
        "--readuicr",
    ])
    .context("network-core backup failed; a protected unit needs a manual recover")?;

    let app_backup_bytes = hex_bytes(&fs::read_to_string(&app_backup)?)?;
    let record = manufacturing_record(
        Product::Lite1,
        &app_backup_bytes,
        manufacturing.start,
        &args.manufacturing,
    )?;
    let backup = args.keep_settings.then_some(app_backup_bytes.as_slice());
    let (app, net) = split_image(
        &image,
        backup,
        settings,
        manufacturing.clone(),
        record.as_ref(),
        net_flash,
    )?;
    let app_hex = args.backup_dir.join("provision-app.hex");
    let net_hex = args.backup_dir.join("provision-net.hex");
    fs::write(&app_hex, write_hex(&app))?;
    fs::write(&net_hex, write_hex(&net))?;

    nrfjprog(&["--coprocessor", "CP_NETWORK", "--recover"])?;
    nrfjprog(&["--recover"])?;
    nrfjprog(&[
        "--coprocessor",
        "CP_NETWORK",
        "--program",
        path(&net_hex)?,
        "--verify",
        "--chiperase",
    ])?;
    nrfjprog(&[
        "--coprocessor",
        "CP_APPLICATION",
        "--program",
        path(&app_hex)?,
        "--verify",
        "--chiperase",
    ])?;
    nrfjprog(&["--coprocessor", "CP_NETWORK", "--verify", path(&net_hex)?])?;
    nrfjprog(&["--pinreset"])?;
    match &record {
        Some(record) => println!("Verified Lite1 manufacturing serial {}", record.serial()),
        None => println!("Verified Lite1 image; manufacturing record unchanged"),
    }
    println!("Backup in {}", args.backup_dir.display());
    Ok(())
}

#[derive(clap::Args)]
pub(crate) struct LockArgs {
    /// Confirm that this unit should become undebuggable.
    #[arg(long)]
    yes: bool,
}

/// Programming a UICR word can only clear bits, so zero is a valid locked value.
const APPROTECT_LOCKED: &str = "0x0";

pub(crate) fn lock_debug_lite1(args: &LockArgs) -> eros::Result<()> {
    if !args.yes {
        eros::bail!("locking debug is hard to undo on a unit; pass --yes to continue");
    }
    let ids = nrfjprog_output(&["--ids"])?;
    if ids.lines().filter(|line| !line.trim().is_empty()).count() != 1 {
        eros::bail!("connect exactly one J-Link; found:\n{ids}");
    }
    if read_word(FICR_PART)? != 0x5340 {
        eros::bail!("target is not an nRF5340");
    }
    for word in APPROTECT_WORDS {
        if read_word_on(word)? != APPROTECT_DISABLED {
            eros::bail!("{word:#010x} is not in the provisioned open state; refusing to lock");
        }
    }
    for word in APPROTECT_WORDS {
        let mut command = Command::new("nrfjprog");
        command.args(["-f", "NRF53"]);
        if word >= 0x0100_0000 {
            command.args(["--coprocessor", "CP_NETWORK"]);
        }
        crate::cmd::run(command.args([
            "--memwr",
            &format!("{word:#010x}"),
            "--val",
            APPROTECT_LOCKED,
        ]))?;
    }
    nrfjprog(&["--pinreset"])?;
    if read_word(FICR_PART).is_ok() {
        eros::bail!("debug access is still open after reset");
    }
    println!(
        "Debug locked on both cores. Recover with `nrfjprog -f NRF53 --recover`, which erases settings and bonds."
    );
    Ok(())
}

fn read_word_on(address: u32) -> eros::Result<u32> {
    let mut command = Command::new("nrfjprog");
    command.args(["-f", "NRF53"]);
    if address >= 0x0100_0000 {
        command.args(["--coprocessor", "CP_NETWORK"]);
    }
    let out = crate::cmd::output(command.args(["--memrd", &format!("{address:#010x}")]))?;
    let word = out
        .split_whitespace()
        .nth(1)
        .with_context(|| format!("unexpected nrfjprog output {out:?}"))?;
    Ok(u32::from_str_radix(word, 16).with_context(|| format!("bad word {word:?}"))?)
}

/// Reads the Lite1 settings and manufacturing regions and the network-core base from the
/// memory map.
fn layout() -> eros::Result<(Range<u32>, Range<u32>, u32)> {
    let path = crate::cmd::root().join("firmware/memory/memory-lite1.kdl");
    let text =
        fs::read_to_string(&path).with_context(|| format!("could not read {}", path.display()))?;
    let spec = text
        .parse::<memory_spec::MemorySpec>()
        .map_err(|error| eros::error!("invalid lite1 memory layout: {error}"))?;
    let regions = spec.regions();
    let flash = regions
        .get("flash")
        .context("memory map lacks flash regions")?;
    let settings = region_range(region(flash, "settings")?)?;
    let manufacturing = region_range(region(flash, "manufacturing")?)?;
    if manufacturing.end - manufacturing.start < RECORD_LEN as u32 {
        eros::bail!("manufacturing region is smaller than record");
    }
    let net = regions
        .get("netcore_flash")
        .context("memory map lacks netcore_flash")?;
    Ok((settings, manufacturing, address(net)?))
}

fn manufacturing_record(
    product: Product,
    backup: &[(u32, u8)],
    start: u32,
    options: &ManufacturingArgs,
) -> eros::Result<Option<Record>> {
    let supplied = match (
        options.serial.as_deref(),
        options.revision.as_deref(),
        options.batch.as_deref(),
        options.date.as_deref(),
    ) {
        (None, None, None, None) => None,
        (Some(serial), Some(revision), Some(batch), Some(date)) => Some(
            Record::new(product, serial, revision, batch, date)
                .map_err(|error| eros::error!("invalid manufacturing identity: {error}"))?,
        ),
        _ => eros::bail!("pass --serial, --revision, --batch, and --date together"),
    };
    if options.replace_manufacturing {
        if supplied.is_none() {
            eros::bail!("--replace-manufacturing requires all four identity fields");
        }
        return Ok(supplied);
    }
    let mut data = [0xff; RECORD_LEN];
    for (address, byte) in backup {
        if let Some(offset) = address
            .checked_sub(start)
            .filter(|offset| (*offset as usize) < RECORD_LEN)
        {
            data[offset as usize] = *byte;
        }
    }
    let existing =
        if data.iter().all(|byte| *byte == 0xff) {
            None
        } else {
            Some(Record::decode(product, data).map_err(|error| {
                eros::error!("existing manufacturing record is corrupt: {error}")
            })?)
        };
    match (existing, supplied) {
        (Some(existing), None) => Ok(Some(existing)),
        (Some(existing), Some(supplied)) if existing.same_identity(&supplied) => Ok(Some(existing)),
        (Some(_), Some(_)) => {
            eros::bail!("manufacturing identity exists; pass --replace-manufacturing to change it")
        }
        (None, Some(supplied)) => Ok(Some(supplied)),
        (None, None) => Ok(None),
    }
}

fn check_image_ranges(
    image: &[(u32, u8)],
    settings: &Range<u32>,
    manufacturing: &Range<u32>,
) -> eros::Result<()> {
    for (address, _) in image {
        if settings.contains(address) {
            eros::bail!("image writes the settings page; refusing to overwrite unit settings");
        }
        if manufacturing.contains(address) {
            eros::bail!("image overlaps manufacturing record at {address:#010x}");
        }
    }
    Ok(())
}

/// Splits the image by core, adds the settings page from `backup` and keeps
/// both access ports open. Refuses an image that already writes the settings page.
fn split_image(
    image: &[(u32, u8)],
    backup: Option<&[(u32, u8)]>,
    settings: Range<u32>,
    manufacturing: Range<u32>,
    record: Option<&Record>,
    net_flash: u32,
) -> eros::Result<(BTreeMap<u32, u8>, BTreeMap<u32, u8>)> {
    check_image_ranges(image, &settings, &manufacturing)?;
    let mut bytes: BTreeMap<u32, u8> = image.iter().copied().collect();
    if let Some(backup) = backup {
        bytes.extend(
            backup
                .iter()
                .filter(|(address, byte)| settings.contains(address) && *byte != 0xFF)
                .copied(),
        );
    }
    if let Some(record) = record {
        for (offset, byte) in record.as_bytes().iter().copied().enumerate() {
            bytes.insert(manufacturing.start + offset as u32, byte);
        }
    }
    for word in APPROTECT_WORDS {
        for (offset, byte) in APPROTECT_DISABLED.to_le_bytes().into_iter().enumerate() {
            bytes.insert(word + offset as u32, byte);
        }
    }
    let net = bytes.split_off(&net_flash);
    Ok((bytes, net))
}

fn path(path: &Path) -> eros::Result<&str> {
    Ok(path
        .to_str()
        .with_context(|| format!("{} is not UTF-8", path.display()))?)
}

fn nrfjprog(args: &[&str]) -> eros::Result<()> {
    nrfjprog_family("NRF53", args)
}

fn nrfjprog_family(family: &str, args: &[&str]) -> eros::Result<()> {
    crate::cmd::run(Command::new("nrfjprog").args(["-f", family]).args(args))
}

fn nrfjprog_output(args: &[&str]) -> eros::Result<String> {
    nrfjprog_output_family("NRF53", args)
}

fn nrfjprog_output_family(family: &str, args: &[&str]) -> eros::Result<String> {
    crate::cmd::output(Command::new("nrfjprog").args(["-f", family]).args(args))
}

fn read_word(address: u32) -> eros::Result<u32> {
    read_word_family("NRF53", address)
}

fn read_word_family(family: &str, address: u32) -> eros::Result<u32> {
    let out = nrfjprog_output_family(family, &["--memrd", &format!("{address:#010x}")])?;
    let word = out
        .split_whitespace()
        .nth(1)
        .with_context(|| format!("unexpected nrfjprog output {out:?}"))?;
    Ok(u32::from_str_radix(word, 16).with_context(|| format!("bad word {word:?}"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETTINGS: Range<u32> = 0xFE000..0x0010_0000;
    const NET: u32 = 0x0100_0000;

    const MANUFACTURING: Range<u32> = 0xFB000..0xFC000;

    fn record() -> Record {
        Record::new(Product::Lite1, "ABC-123", "R1", "BATCH1", "2026-12-11")
            .expect("valid manufacturing record")
    }

    fn options(replace_manufacturing: bool) -> ManufacturingArgs {
        ManufacturingArgs {
            serial: Some("NEW".into()),
            revision: Some("R2".into()),
            batch: Some("BATCH2".into()),
            date: Some("2026-12-12".into()),
            replace_manufacturing,
        }
    }

    #[test]
    fn splits_cores_keeps_settings_and_writes_manufacturing_record() {
        let image = [(0x0000, 1), (0xF000, 2), (0x0100_0000, 3), (0x0100_F000, 4)];
        let backup = [(0xFE000, 9), (0xFE001, 0xFF), (0x1000, 7)];
        let expected = record();
        let (app, net) = split_image(
            &image,
            Some(&backup),
            SETTINGS,
            MANUFACTURING,
            Some(&expected),
            NET,
        )
        .unwrap();
        assert_eq!(app[&0xFE000], 9);
        assert!(!app.contains_key(&0xFE001));
        assert!(!app.contains_key(&0x1000));
        assert_eq!(app[&0x0000], 1);
        assert_eq!(net[&0x0100_F000], 4);
        assert!(app.keys().all(|address| *address < NET));
        assert!(net.keys().all(|address| *address >= NET));
        let programmed = std::array::from_fn(|i| app[&(MANUFACTURING.start + i as u32)]);
        assert_eq!(
            Record::decode(Product::Lite1, programmed).unwrap(),
            expected
        );
        assert_eq!(app[&0x00FF_8000], 0xFA);
        assert_eq!(app[&0x00FF_801C], 0xFA);
        assert_eq!(net[&0x01FF_8003], 0x50);
    }
    #[test]
    fn leaves_manufacturing_page_unprogrammed_when_no_record_exists() {
        let (app, _) = split_image(&[(0, 1)], None, SETTINGS, MANUFACTURING, None, NET).unwrap();
        assert!(!app.keys().any(|address| MANUFACTURING.contains(address)));
    }

    #[test]
    fn refuses_image_overlaps_settings_or_manufacturing() {
        assert!(check_image_ranges(&[(0xFE010, 0)], &SETTINGS, &MANUFACTURING).is_err());
        assert!(check_image_ranges(&[(0xFB010, 0)], &SETTINGS, &MANUFACTURING).is_err());
    }
    #[test]
    fn marker_image_rejects_reserved_regions_and_out_of_flash() {
        let layout = marker_layout().expect("marker flash layout");
        for address in [0xC010, 0xE010, 0x10010, 0x48000, 0x80000] {
            assert!(
                check_marker_image(&[(address, 0)], &layout).is_err(),
                "{address:#x}"
            );
        }
        check_marker_image(&[(0, 0), (0xDFC4, 0), (0xDFFF, 0), (0x11000, 0)], &layout)
            .expect("bootloader code, fixed version record, and application");
    }
    #[test]
    fn preserves_existing_identity_and_requires_explicit_replacement() {
        let existing = record();
        let backup: Vec<_> = existing
            .as_bytes()
            .iter()
            .copied()
            .enumerate()
            .map(|(offset, byte)| (MANUFACTURING.start + offset as u32, byte))
            .collect();
        assert_eq!(
            manufacturing_record(
                Product::Lite1,
                &backup,
                MANUFACTURING.start,
                &ManufacturingArgs::default()
            )
            .unwrap(),
            Some(existing)
        );
        manufacturing_record(
            Product::Lite1,
            &backup,
            MANUFACTURING.start,
            &options(false),
        )
        .expect_err("cannot change an assigned serial without explicit replacement");
        assert_eq!(
            manufacturing_record(Product::Lite1, &backup, MANUFACTURING.start, &options(true))
                .expect("explicit replacement")
                .expect("supplied record")
                .serial(),
            "NEW"
        );
    }

    #[test]
    fn missing_record_is_optional_but_corrupt_record_requires_explicit_repair() {
        assert_eq!(
            manufacturing_record(
                Product::Lite1,
                &[],
                MANUFACTURING.start,
                &ManufacturingArgs::default()
            )
            .unwrap(),
            None
        );
        let damaged = [(MANUFACTURING.start, 0)];
        manufacturing_record(
            Product::Lite1,
            &damaged,
            MANUFACTURING.start,
            &options(false),
        )
        .expect_err("corrupt data must not be mistaken for a blank unit");
        let repaired = manufacturing_record(
            Product::Lite1,
            &damaged,
            MANUFACTURING.start,
            &options(true),
        )
        .expect("explicit replacement can restore a damaged record")
        .expect("supplied record");
        assert_eq!(repaired.serial(), "NEW");
    }
}
