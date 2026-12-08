//! The firmware release manifests in `firmware/manifests`, and the offline pack
//! built from them.
//!
//! `releases.nightly.json` takes every new release (`release.rs` prepends the
//! entry its `gen-release` builds). `promote` copies an entry from there to
//! `releases.stable.json`. Both files are schema 2, newest entry first, because
//! hosts install the first entry they can. `build_pack` downloads the newest
//! releases listed in those files into a folder an offline Odyssey reads.
//!
//! Manifests are handled as untyped JSON so that fields this code does not know
//! survive a rewrite; `validate` checks only the schema in
//! `odyssey_firmware_manifest`.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use eros::Context as _;
use odyssey_firmware_manifest::{FileEntry, FirmwareManifest, asset_filename};
use serde_json::Value;

use super::{FileDigest, create_dir, download};
use crate::cmd;

/// Relative to the repository root.
pub(super) const MANIFESTS: &str = "firmware/manifests";
pub(super) const NIGHTLY: &str = "releases.nightly.json";
const STABLE: &str = "releases.stable.json";
const PACK_README: &str = "Odyssey offline firmware pack.\n\n\
Put this folder where the 'firmware_pack_dir' policy points (by default\n\
%ProgramData%\\OdysseyArm\\Odyssey\\firmware-pack) and restart Odyssey. Keep the layout\n\
as it is; Odyssey only offers a firmware release when every file it lists is here.\n\
SHA256SUMS lists the checksum of every firmware file.\n\
THIRD_PARTY_NOTICES.txt contains dependency license texts and attribution.\n";

pub(super) fn read(path: &Path) -> eros::Result<Value> {
    let text =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    let manifest: Value = serde_json::from_str(&text)
        .with_context(|| format!("{} is not valid JSON", path.display()))?;
    validate(&manifest)
        .with_context(|| format!("{} is not a valid firmware manifest", path.display()))?;
    Ok(manifest)
}

fn validate(manifest: &Value) -> eros::Result<()> {
    let manifest: FirmwareManifest =
        serde_json::from_value(manifest.clone()).context("manifest fields do not match schema")?;
    if manifest.version != 2 {
        eros::bail!("firmware manifest must use schema 2");
    }
    for (device, entries) in manifest.devices {
        for entry in entries.firmwares {
            if entry
                .files
                .get("stage2-bootloader")
                .is_some_and(|file| file.release.is_some())
            {
                eros::bail!("{device} stage2 bootloader uses obsolete release counter");
            }
        }
    }
    Ok(())
}

/// Two-space indented with a trailing newline, the layout jq wrote. Replaced
/// whole, so an interrupted write leaves the old manifest.
pub(super) fn write(path: &Path, manifest: &Value) -> eros::Result<()> {
    validate(manifest)?;
    let mut text =
        serde_json::to_string_pretty(manifest).context("could not serialize the manifest")?;
    text.push('\n');
    let staging = path.with_extension("json.tmp");
    fs::write(&staging, text).with_context(|| format!("could not write {}", staging.display()))?;
    fs::rename(&staging, path).with_context(|| format!("could not replace {}", path.display()))?;
    Ok(())
}

/// Put `entry` first in the device's firmwares, creating the list if needed.
/// The marker control board and the dongle are versioned strictly upward, so
/// for them an entry that is not newer than the head is refused.
pub(super) fn prepend(manifest: &mut Value, device: &str, entry: Value) -> eros::Result<()> {
    if matches!(device, "marker-control-board" | "dongle")
        && let Some(head) = entries(manifest, device).first()
        && version_cmp(
            entry["version"].as_str().unwrap_or_default(),
            head["version"].as_str().unwrap_or_default(),
        ) != Ordering::Greater
    {
        eros::bail!("{device} release must be newer than current head");
    }
    match &mut manifest["devices"][device]["firmwares"] {
        Value::Array(firmwares) => firmwares.insert(0, entry),
        firmwares @ Value::Null => *firmwares = Value::Array(vec![entry]),
        _ => eros::bail!("firmwares of {device} is not a list"),
    }
    Ok(())
}

/// A manifest file's release counter. Files that predate the counter count as 0.
pub(super) fn release_of(file: &Value) -> u64 {
    file.get("release").and_then(Value::as_u64).unwrap_or(0)
}

/// The device's entries, newest first. Empty when the device is not listed.
fn entries<'a>(manifest: &'a Value, device: &str) -> &'a [Value] {
    entries_of(&manifest["devices"][device])
}

/// The newest nightly entry of `device`, if it has one.
pub(crate) fn nightly_head(device: &str) -> eros::Result<Option<Value>> {
    let manifest = read(&cmd::root().join(MANIFESTS).join(NIGHTLY))?;
    Ok(entries(&manifest, device).first().cloned())
}

pub(super) fn promote(device: &str, version: &str) -> eros::Result<()> {
    let dir = cmd::root().join(MANIFESTS);
    let nightly = read(&dir.join(NIGHTLY))?;
    let stable_path = dir.join(STABLE);
    let mut stable = read(&stable_path)?;
    promote_entry(&nightly, &mut stable, device, version)?;
    write(&stable_path, &stable)?;
    println!("Promoted {device} {version} to stable");
    Ok(())
}

/// Copy `device` `version` from `nightly` to the head of `stable`. Every refusal
/// comes before `stable` changes.
fn promote_entry(
    nightly: &Value,
    stable: &mut Value,
    device: &str,
    version: &str,
) -> eros::Result<()> {
    let Some(entry) = entries(nightly, device)
        .iter()
        .find(|entry| entry["version"] == version)
    else {
        eros::bail!("{device} {version} is not in {NIGHTLY}");
    };
    let promoted = entries(stable, device);
    if promoted.iter().any(|entry| entry["version"] == version) {
        eros::bail!("{device} {version} is already in {STABLE}");
    }
    // Hosts take the first installable entry, so stable has to stay newest-first.
    // Prepending anything that is not newer than the head would break that.
    let head = promoted.first();
    if let Some(head_version) = head.and_then(|head| head["version"].as_str())
        && version_cmp(version, head_version) == Ordering::Less
    {
        eros::bail!(
            "{version} is not newer than {head_version}, stable's current newest for {device}; promote in order."
        );
    }
    let required_bootloader =
        semver::Version::parse(entry["requires_bootloader"].as_str().unwrap_or("0.0.0"))
            .context("nightly entry has invalid requires_bootloader SemVer")?;
    let carried_bootloader = head
        .and_then(|head| head["files"]["stage2-bootloader"]["version"].as_str())
        .map(semver::Version::parse)
        .transpose()
        .context("stable entry has invalid stage2 bootloader SemVer")?
        .unwrap_or_else(|| semver::Version::new(0, 0, 0));
    if required_bootloader > carried_bootloader {
        eros::bail!(
            "{version} requires bootloader {required_bootloader} but stable's newest entry for {device} carries {carried_bootloader}; promote the bridge entry that carries it first."
        );
    }
    // A stable unit installs stable's head, so the candidate's net-core floor has
    // to be one that head delivers. Promoting the entry that requires a net core
    // before the bridge carrying it would publish a head no stable unit can ever
    // install.
    let required = entry["requires_netcore"].as_u64().unwrap_or(0);
    let carried = head.map_or(0, |head| release_of(&head["files"]["net-core"]));
    if required > carried {
        eros::bail!(
            "{version} requires net core release {required} but stable's newest entry for {device} carries {carried}; \
             promote the bridge entry that carries release {required} first."
        );
    }
    prepend(stable, device, entry.clone())
}

/// Orders versions like `sort -V`: digit runs compare as numbers, other runs as
/// text, and a version that is a prefix of another sorts first.
/// shortcut: none of sort -V's `~` or file-suffix rules, upgrade if versions grow them.
fn version_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (a_run, a_rest) = split_run(a);
        let (b_run, b_rest) = split_run(b);
        let order = match (a_run.is_empty(), b_run.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            (false, false) => run_cmp(a_run, b_run),
        };
        if order != Ordering::Equal {
            return order;
        }
        (a, b) = (a_rest, b_rest);
    }
}

/// The leading run of all-digit or all-non-digit characters, and the rest.
fn split_run(text: &str) -> (&str, &str) {
    let digits = text.starts_with(|c: char| c.is_ascii_digit());
    let end = text
        .find(|c: char| c.is_ascii_digit() != digits)
        .unwrap_or(text.len());
    text.split_at(end)
}

fn run_cmp(a: &str, b: &str) -> Ordering {
    let numeric = |run: &str| run.bytes().all(|b| b.is_ascii_digit());
    if !(numeric(a) && numeric(b)) {
        return a.cmp(b);
    }
    let (a, b) = (a.trim_start_matches('0'), b.trim_start_matches('0'));
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Channel {
    Stable,
    #[value(alias = "alpha")]
    Nightly,
}

impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }
}

#[derive(clap::Args)]
pub(crate) struct PackArgs {
    /// The folder to write the pack into.
    out: PathBuf,
    /// A channel to include. Repeat for both [default: stable].
    #[arg(long = "channel", value_enum)]
    channels: Vec<Channel>,
    /// Only this device. Repeat for more [default: all].
    #[arg(long = "device")]
    devices: Vec<String>,
    /// Newest releases per device.
    #[arg(long, default_value_t = 2)]
    latest: usize,
    /// The directory holding releases.*.json [default: firmware/manifests].
    #[arg(long)]
    manifests: Option<PathBuf>,
    /// The GitHub repository the releases live in.
    #[arg(long, default_value = "odysseyarm/odyssey")]
    repo: String,
}

pub(super) fn build_pack(args: &PackArgs) -> eros::Result<()> {
    let manifests = args
        .manifests
        .clone()
        .unwrap_or_else(|| cmd::root().join(MANIFESTS));
    let channels = if args.channels.is_empty() {
        &[Channel::Stable][..]
    } else {
        &args.channels
    };
    let out = &args.out;
    create_dir(out)?;
    // Relative path -> digest, so a file shared by releases is fetched once.
    let mut have = BTreeMap::<String, (String, u64)>::new();
    for channel in channels {
        let mut source = read(&manifests.join(format!("releases.{}.json", channel.name())))?;
        select(&mut source, channel.name(), &args.devices, args.latest)?;
        let typed: FirmwareManifest = serde_json::from_value(source.clone())
            .context("manifest fields do not match schema")?;
        let assets = pack_assets(&typed)?;
        for (relative, file) in &assets {
            if let Some((existing_sha, existing_size)) = have.get(relative) {
                check_shared_asset_digest(
                    relative,
                    Some(&file.sha256),
                    Some(file.size),
                    existing_sha,
                    *existing_size,
                )?;
                continue;
            }
            let data = download(&format!(
                "https://github.com/{}/releases/download/{relative}",
                args.repo
            ))?;
            let digest = FileDigest::of(&data);
            let expected_sha = &file.sha256;
            if &digest.sha256 != expected_sha || digest.size != file.size {
                eros::bail!(
                    "{relative}: expected {} bytes / {expected_sha}, got {} bytes / {}",
                    file.size,
                    digest.size,
                    digest.sha256
                );
            }
            let target = out.join(relative);
            if let Some(parent) = target.parent() {
                create_dir(parent)?;
            }
            fs::write(&target, &data)
                .with_context(|| format!("could not write {}", target.display()))?;
            println!("{relative}  ({} bytes)", digest.size);
            have.insert(relative.clone(), (digest.sha256, digest.size));
        }
        write(
            &out.join(format!("releases.{}.json", channel.name())),
            &source,
        )?;

        // The same check Odyssey does when it loads the pack.
        for (relative, file) in &assets {
            let path = out.join(relative);
            let size = fs::metadata(&path)
                .ok()
                .filter(fs::Metadata::is_file)
                .map(|meta| meta.len());
            if size != Some(file.size) {
                eros::bail!(
                    "incomplete pack: {} is missing or the wrong size",
                    path.display()
                );
            }
        }
    }
    finish_pack(out, &have)
}

/// Notices, `SHA256SUMS` and README for the firmware files in `have`.
fn finish_pack(out: &Path, have: &BTreeMap<String, (String, u64)>) -> eros::Result<()> {
    // Written, not copied: a read-only source would block the next pack run.
    let notices = cmd::root().join("THIRD_PARTY_NOTICES.txt");
    let text =
        fs::read(&notices).with_context(|| format!("could not read {}", notices.display()))?;
    fs::write(out.join("THIRD_PARTY_NOTICES.txt"), text)
        .with_context(|| format!("could not write notices into {}", out.display()))?;
    let mut sums = String::new();
    for (relative, (digest, _)) in have {
        writeln!(sums, "{digest}  {relative}").expect("writing to String cannot fail");
    }
    let sums_path = out.join("SHA256SUMS");
    fs::write(&sums_path, sums)
        .with_context(|| format!("could not write {}", sums_path.display()))?;
    let readme = out.join("README.txt");
    fs::write(&readme, PACK_README)
        .with_context(|| format!("could not write {}", readme.display()))?;
    println!(
        "pack written to {}: {} firmware files",
        out.display(),
        have.len()
    );
    Ok(())
}

/// Adds one release of `device`, built from the images in `images`, to the
/// pack in `out`, replacing that device's earlier release and keeping other
/// devices. Both channels list it so the host's channel setting does not
/// matter. `entry` names each file with its component fields; this adds the
/// hashes and sizes. The application must carry `entry`'s version string,
/// which is what the host compares after the update.
pub(crate) fn write_local_pack(
    out: &Path,
    images: &Path,
    device: &str,
    mut entry: Value,
) -> eros::Result<()> {
    let version = entry["version"].as_str().unwrap_or_default().to_owned();
    let Some(files) = entry["files"].as_object_mut() else {
        eros::bail!("local release entry lists no files");
    };
    for (key, file) in files.iter_mut() {
        let path = images.join(asset_filename(key));
        let data = fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
        let stamp = match key.as_str() {
            "stage2-bootloader" => Some(format!(
                "BOOTLOADER {}",
                file["version"].as_str().unwrap_or_default()
            )),
            key if key.starts_with("app") => Some(version.clone()),
            _ => None,
        };
        if let Some(stamp) = stamp
            && !data.windows(stamp.len()).any(|w| w == stamp.as_bytes())
        {
            eros::bail!(
                "{} does not carry {stamp:?}: rebuild it from this checkout",
                path.display()
            );
        }
        let digest = FileDigest::of(&data);
        file["sha256"] = digest.sha256.into();
        file["size"] = digest.size.into();
    }
    entry["min_desktop"] = cmd::package_version("crates/odyssey-desktop")?.into();
    let single = serde_json::json!({
        "version": 2,
        "devices": { device: { "firmwares": [entry] } },
    });
    validate(&single)?;
    let typed: FirmwareManifest =
        serde_json::from_value(single.clone()).context("manifest fields do not match schema")?;
    create_dir(out)?;
    for (relative, file) in pack_assets(&typed)? {
        let name = Path::new(&relative)
            .file_name()
            .context("pack asset has no file name")?;
        let target = out.join(&relative);
        if let Some(parent) = target.parent() {
            create_dir(parent)?;
        }
        // Written, not copied, so files from a read-only store stay replaceable.
        let data = fs::read(images.join(name))
            .with_context(|| format!("could not read {}", images.join(name).display()))?;
        fs::write(&target, &data)
            .with_context(|| format!("could not write {}", target.display()))?;
        println!("{relative}  ({} bytes)", file.size);
    }
    let stable = out.join("releases.stable.json");
    let mut manifest = if stable.is_file() {
        read(&stable)?
    } else {
        serde_json::json!({ "version": 2, "devices": {} })
    };
    manifest["devices"][device] = single["devices"][device].clone();
    for channel in ["stable", "nightly"] {
        write(&out.join(format!("releases.{channel}.json")), &manifest)?;
    }
    let typed: FirmwareManifest =
        serde_json::from_value(manifest).context("manifest fields do not match schema")?;
    let have = pack_assets(&typed)?
        .into_iter()
        .map(|(relative, file)| (relative, (file.sha256.clone(), file.size)))
        .collect();
    finish_pack(out, &have)
}

/// Keep the listed devices (all when none is listed) and their newest `latest`
/// entries, and refuse an entry missing an application slot.
fn select(
    source: &mut Value,
    channel: &str,
    devices: &[String],
    latest: usize,
) -> eros::Result<()> {
    let Some(listed) = source["devices"].as_object_mut() else {
        eros::bail!("the {channel} manifest has no devices");
    };
    if !devices.is_empty() {
        listed.retain(|device, _| devices.contains(device));
    }
    if listed.is_empty() {
        eros::bail!("no device in the {channel} manifest matches {devices:?}");
    }
    for (device, info) in listed.iter_mut() {
        let Some(firmwares) = info["firmwares"].as_array_mut() else {
            eros::bail!("{device} in the {channel} manifest has no firmwares list");
        };
        firmwares.truncate(latest);
        for entry in firmwares.iter() {
            validate_layout(entry)
                .and_then(|()| {
                    if device == "dongle" {
                        validate_dongle_packages(&entry["files"])?;
                    }
                    Ok(())
                })
                .with_context(|| {
                    format!("{device} {}", entry["version"].as_str().unwrap_or_default())
                })?;
        }
    }
    Ok(())
}

fn validate_layout(entry: &Value) -> eros::Result<()> {
    let files = &entry["files"];
    let single = files.get("app").is_some();
    let a = files.get("app-a").is_some();
    let b = files.get("app-b").is_some();
    if single {
        if a || b
            || files.get("net-core").is_some()
            || files.get("stage2-bootloader").is_some()
            || entry["requires_netcore"].as_u64() != Some(0)
        {
            eros::bail!(
                "single app layout has bank/core/bootloader files or nonzero requires_netcore"
            );
        }
    } else if !a || !b {
        let missing = if a { "app-b" } else { "app-a" };
        eros::bail!("lists no {missing}");
    }
    Ok(())
}

fn check_shared_asset_digest(
    relative: &str,
    expected_sha: Option<&str>,
    expected_size: Option<u64>,
    existing_sha: &str,
    existing_size: u64,
) -> eros::Result<()> {
    if expected_sha != Some(existing_sha) || expected_size != Some(existing_size) {
        eros::bail!("{relative}: selected manifests disagree on asset digest");
    }
    Ok(())
}

fn validate_dongle_packages(files: &Value) -> eros::Result<()> {
    let packages = [
        "bridge-fanstel",
        "bridge-laird",
        "bootloader-fanstel",
        "bootloader-laird",
    ];
    if packages.into_iter().any(|key| files.get(key).is_some())
        && let Some(missing) = packages.into_iter().find(|&key| files.get(key).is_none())
    {
        eros::bail!("missing dongle provisioning asset {missing}");
    }
    Ok(())
}

fn pack_assets(source: &FirmwareManifest) -> eros::Result<Vec<(String, &FileEntry)>> {
    let mut assets = Vec::new();
    for (device, info) in &source.devices {
        for entry in &info.firmwares {
            for (key, file) in &entry.files {
                let tag = entry
                    .asset_source(key)
                    .with_context(|| {
                        format!("{device} {}: no release source for {key}", entry.version)
                    })?
                    .tag(device);
                assets.push((format!("{tag}/{}", asset_filename(key)), file));
            }
        }
    }
    assets.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    Ok(assets)
}

/// A device's entries, newest first. Empty when it lists no firmwares.
fn entries_of(info: &Value) -> &[Value] {
    info["firmwares"].as_array().map_or(&[][..], Vec::as_slice)
}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;

    #[test]
    fn partial_dongle_provisioning_assets_are_rejected() {
        let files = json!({"app": {}, "bridge-fanstel": {}, "bootloader-fanstel": {}});
        validate_dongle_packages(&files).expect_err("each vendor needs both packages");
    }

    #[test]
    fn writer_rejects_invalid_schema_and_preserves_unknown_metadata() {
        let path =
            std::env::temp_dir().join(format!("odyssey-manifest-{}.json", std::process::id()));
        fs::write(&path, "original").expect("create sentinel manifest");
        let invalid = json!({
            "version": 2,
            "devices": { "unit": { "firmwares": [{
                "version": "1.2.3",
                "requires_bootloader": "0.0.0",
                "min_desktop": "0.1.0",
                "files": {}
            }] } }
        });
        assert!(write(&path, &invalid).is_err());
        assert_eq!(
            fs::read_to_string(&path).expect("read sentinel"),
            "original"
        );

        let mut valid = manifest(vec![entry("1.2.3", 0, None)]);
        valid["future"] = json!(true);
        valid["devices"]["atslite1"]["firmwares"][0]["future"] = json!("retained");
        write(&path, &valid).expect("write valid manifest");
        let roundtrip = read(&path).expect("read valid manifest");
        assert_eq!(roundtrip["future"], true);
        assert_eq!(
            roundtrip["devices"]["atslite1"]["firmwares"][0]["future"],
            "retained"
        );
        fs::remove_file(path).expect("remove test manifest");
    }

    /// A nightly entry: `carried` is the net-core release it ships, if any.
    fn entry(version: &str, requires_netcore: u64, carried: Option<u64>) -> Value {
        let mut files = json!({ "app-a": { "sha256": "00", "size": 1 } });
        if let Some(release) = carried {
            files["net-core"] = json!({ "sha256": "00", "size": 1, "release": release });
        }
        json!({
            "version": version,
            "requires_bootloader": "0.0.0",
            "requires_netcore": requires_netcore,
            "min_desktop": "0.6.0",
            "files": files,
        })
    }

    fn manifest(entries: Vec<Value>) -> Value {
        json!({ "version": 2, "devices": { "atslite1": { "firmwares": Value::Array(entries) } } })
    }

    /// Nightly holds the bridge chain: 0.2.1 carries net core 2, 0.3.0 requires it.
    fn nightly() -> Value {
        manifest(vec![
            entry("0.3.0", 2, Some(2)),
            entry("0.2.1", 0, Some(2)),
            entry("0.2.0", 0, Some(1)),
            entry("0.1.0", 0, None),
        ])
    }

    fn refused(stable: Vec<Value>, version: &str) -> String {
        let mut stable = manifest(stable);
        let before = stable.clone();
        let error = promote_entry(&nightly(), &mut stable, "atslite1", version)
            .expect_err("expected a refusal");
        assert_eq!(stable, before, "stable changed despite the refusal");
        error.to_string()
    }

    fn versions(stable: &Value) -> Vec<&str> {
        entries(stable, "atslite1")
            .iter()
            .filter_map(|entry| entry["version"].as_str())
            .collect()
    }

    #[test]
    fn post_bridge_entry_before_its_bridge_is_refused() {
        let error = refused(vec![entry("0.1.0", 0, None)], "0.3.0");
        assert!(error.contains("promote the bridge entry"), "{error}");
    }

    #[test]
    fn the_bridge_then_the_entry_requiring_it_promote_in_order() {
        let mut stable = manifest(vec![entry("0.1.0", 0, None)]);
        promote_entry(&nightly(), &mut stable, "atslite1", "0.2.1").expect("the bridge promotes");
        promote_entry(&nightly(), &mut stable, "atslite1", "0.3.0")
            .expect("the entry requiring the bridge's release promotes");
        assert_eq!(versions(&stable), ["0.3.0", "0.2.1", "0.1.0"]);
        assert_eq!(
            entries(&stable, "atslite1")[0],
            entries(&nightly(), "atslite1")[0]
        );
    }

    #[test]
    fn a_floor_above_the_heads_net_core_is_refused() {
        // Judged against stable's head, not against anything in nightly.
        let error = refused(
            vec![entry("0.2.0", 0, Some(1)), entry("0.1.0", 0, None)],
            "0.3.0",
        );
        assert!(error.contains("carries 1"), "{error}");
    }

    #[test]
    fn an_older_version_than_the_head_is_refused_before_the_floor() {
        let error = refused(
            vec![entry("0.2.1", 0, Some(2)), entry("0.1.0", 0, None)],
            "0.2.0",
        );
        assert!(error.contains("not newer"), "{error}");
    }

    #[test]
    fn unknown_and_duplicate_versions_are_refused() {
        let error = refused(vec![], "9.9.9");
        assert!(
            error.contains("atslite1 9.9.9 is not in releases.nightly.json"),
            "{error}"
        );
        let error = refused(vec![entry("0.1.0", 0, None)], "0.1.0");
        assert!(error.contains("already in releases.stable.json"), "{error}");
    }

    #[test]
    fn a_device_new_to_stable_gets_its_first_entry() {
        let mut stable = json!({ "version": 2, "devices": {} });
        promote_entry(&nightly(), &mut stable, "atslite1", "0.1.0")
            .expect("empty stable takes any entry");
        assert_eq!(versions(&stable), ["0.1.0"]);
    }

    #[test]
    fn version_cmp_orders_like_sort_v() {
        assert_eq!(version_cmp("0.2.10", "0.2.9"), Ordering::Greater);
        assert_eq!(version_cmp("0.3.0", "0.2.1"), Ordering::Greater);
        assert_eq!(version_cmp("0.1.0", "0.1.0"), Ordering::Equal);
        assert_eq!(version_cmp("1.0.0", "1.0.0-rc1"), Ordering::Less);
        assert_eq!(version_cmp("0.10.0", "0.9.99"), Ordering::Greater);
        assert_eq!(version_cmp("01.0", "1.0"), Ordering::Equal);
    }

    fn pack_source() -> Value {
        let full =
            |version: &str| json!({ "version": version, "files": { "app-a": {}, "app-b": {} } });
        json!({ "version": 2, "devices": {
            "atslite1": { "firmwares": [full("0.3.0"), full("0.2.0"), full("0.1.0")] },
            "legacy-atslite1": { "firmwares": [full("0.1.22")] },
        }})
    }

    #[test]
    fn select_keeps_the_newest_entries_of_the_listed_devices() {
        let mut source = pack_source();
        select(&mut source, "stable", &["atslite1".to_owned()], 2).expect("atslite1 is listed");
        assert_eq!(versions(&source), ["0.3.0", "0.2.0"]);
        assert!(source["devices"].get("legacy-atslite1").is_none());

        let mut source = pack_source();
        select(&mut source, "stable", &[], 2).expect("all devices");
        assert_eq!(entries(&source, "legacy-atslite1").len(), 1);
    }

    #[test]
    fn select_refuses_no_matching_device_and_a_missing_app_slot() {
        select(&mut pack_source(), "nightly", &["vm".to_owned()], 2)
            .expect_err("unlisted device is rejected");

        let mut source = pack_source();
        source["devices"]["atslite1"]["firmwares"][1]["files"]
            .as_object_mut()
            .expect("files is an object")
            .remove("app-b");
        select(&mut source, "stable", &[], 2).expect_err("missing app slot is rejected");
        select(&mut source, "stable", &[], 1).expect("entry beyond --latest is excluded");
    }

    #[test]
    fn pack_accepts_single_or_dual_but_not_mixed_layouts() {
        validate_layout(&json!({"files": {"app": {}}, "requires_netcore": 0}))
            .expect("single app layout is valid");
        validate_layout(&json!({"files": {"app-a": {}, "app-b": {}}}))
            .expect("dual app layout is valid");
        for entry in [
            json!({"files": {"app": {}, "app-a": {}}, "requires_netcore": 0}),
            json!({"files": {"app": {}, "net-core": {}}, "requires_netcore": 0}),
            json!({"files": {"app": {}, "stage2-bootloader": {}}, "requires_netcore": 0}),
            json!({"files": {"app": {}}, "requires_netcore": 1}),
            json!({"files": {"app-a": {}}}),
            json!({"files": {}}),
        ] {
            validate_layout(&entry).expect_err("mixed app layout is rejected");
        }
    }

    #[test]
    fn pack_rejects_different_digests_for_a_shared_asset_path() {
        check_shared_asset_digest("tag/app.bin", Some("same"), Some(1), "same", 1)
            .expect("matching digest and size share one asset");
        check_shared_asset_digest("tag/app.bin", Some("different"), Some(1), "same", 1)
            .expect_err("different digests cannot share one asset");
        check_shared_asset_digest("tag/app.bin", None, Some(1), "same", 1)
            .expect_err("shared asset must include digest");
        check_shared_asset_digest("tag/app.bin", Some("same"), Some(2), "same", 1)
            .expect_err("different sizes cannot share one asset");
    }

    #[test]
    fn dongle_pack_requires_its_application() {
        let mut source = json!({"version": 2, "devices": {"dongle": {"firmwares": [{
            "version": "0.1.16", "requires_netcore": 0, "files": {"app": {}}
        }]}}});
        select(&mut source, "nightly", &[], 1).unwrap();
        source["devices"]["dongle"]["firmwares"][0]["files"]
            .as_object_mut()
            .unwrap()
            .remove("app");
        select(&mut source, "nightly", &[], 1).expect_err("missing application is rejected");
    }

    #[test]
    fn dongle_pack_uses_pinned_bootloader_release() {
        let file = json!({"sha256": "digest", "size": 1});
        let manifest = serde_json::from_value(json!({
            "version": 2,
            "devices": {"dongle": {"firmwares": [{
                "version": "0.1.16",
                "requires_bootloader": "1.0.0",
                "requires_netcore": 0,
                "min_desktop": "0.7.5",
                "files": {
                    "app": file,
                    "bridge-fanstel": file,
                    "bridge-laird": file,
                    "bootloader-fanstel": file,
                    "bootloader-laird": file,
                },
            }]}},
        }))
        .unwrap();
        let assets = pack_assets(&manifest).unwrap();
        assert_eq!(
            assets
                .iter()
                .map(|(path, _)| path.as_str())
                .collect::<Vec<_>>(),
            [
                "dongle-bootloader-v1.0.0/bootloader-fanstel.zip",
                "dongle-bootloader-v1.0.0/bootloader-laird.zip",
                "dongle-bootloader-v1.0.0/bridge-fanstel.zip",
                "dongle-bootloader-v1.0.0/bridge-laird.zip",
                "dongle-v0.1.16/app.bin",
            ]
        );
    }

    #[test]
    fn marker_alpha_prepend_preserves_newest_first_without_mutating_on_refusal() {
        let mut source = json!({"devices": {}});
        prepend(
            &mut source,
            "marker-control-board",
            json!({"version": "0.2.0"}),
        )
        .unwrap();
        let before = source.clone();
        for version in ["0.1.0", "0.2.0"] {
            prepend(
                &mut source,
                "marker-control-board",
                json!({"version": version}),
            )
            .expect_err("non-newer version is refused");
            assert_eq!(source, before);
        }
        prepend(
            &mut source,
            "marker-control-board",
            json!({"version": "0.3.0"}),
        )
        .unwrap();
        assert_eq!(
            source["devices"]["marker-control-board"]["firmwares"][0]["version"],
            "0.3.0"
        );
        assert_eq!(
            source["devices"]["marker-control-board"]["firmwares"][1]["version"],
            "0.2.0"
        );
    }

    #[test]
    fn dongle_prepend_refuses_a_version_that_is_not_newer() {
        let mut source = json!({"devices": {}});
        prepend(&mut source, "dongle", json!({"version": "0.2.0"})).unwrap();
        let before = source.clone();
        for version in ["0.1.9", "0.2.0"] {
            prepend(&mut source, "dongle", json!({"version": version}))
                .expect_err("non-newer version is refused");
            assert_eq!(source, before, "{version}");
        }
        prepend(&mut source, "dongle", json!({"version": "0.10.0"})).unwrap();
        assert_eq!(
            source["devices"]["dongle"]["firmwares"][0]["version"],
            "0.10.0"
        );
    }
}
