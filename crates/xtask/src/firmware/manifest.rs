//! The firmware pack Odyssey Desktop installs beside itself: this checkout's
//! images and the `releases.json` manifest that pins them.
//!
//! Manifests are handled as untyped JSON so that fields this code does not know
//! survive a rewrite; `validate` checks only the schema in
//! `odyssey_firmware_manifest`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use eros::Context as _;
use odyssey_firmware_manifest::{FileEntry, FirmwareManifest, asset_filename};
use serde_json::Value;

use super::{FileDigest, create_dir};
use crate::cmd;

const PACK_README: &str = "Odyssey firmware pack.\n\n\
Odyssey Desktop offers these releases to connected devices. Keep the layout as it is;\n\
Odyssey only offers a firmware release when every file it lists is here.\n\
SHA256SUMS lists the checksum of every firmware file.\n\
THIRD_PARTY_NOTICES.txt contains dependency license texts and attribution.\n";

fn read(path: &Path) -> eros::Result<Value> {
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

/// Two-space indented with a trailing newline. Replaced whole, so an
/// interrupted write leaves the old manifest.
fn write(path: &Path, manifest: &Value) -> eros::Result<()> {
    validate(manifest)?;
    let mut text =
        serde_json::to_string_pretty(manifest).context("could not serialize the manifest")?;
    text.push('\n');
    let staging = path.with_extension("json.tmp");
    fs::write(&staging, text).with_context(|| format!("could not write {}", staging.display()))?;
    fs::rename(&staging, path).with_context(|| format!("could not replace {}", path.display()))?;
    Ok(())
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
/// devices. `entry` names each file with its component fields; this adds the
/// hashes and sizes. The application must carry `entry`'s version string,
/// which is what the host compares after the update. `factory_update_at` lists
/// the stage2 versions a unit cannot cross without SWD.
pub(crate) fn write_local_pack(
    out: &Path,
    images: &Path,
    device: &str,
    mut entry: Value,
    factory_update_at: &[semver::Version],
) -> eros::Result<()> {
    let version = entry["version"].as_str().unwrap_or_default().to_owned();
    validate_layout(&entry).with_context(|| format!("{device} {version}"))?;
    if device == "dongle" {
        validate_dongle_packages(&entry["files"])?;
    }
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
    let boundaries: Vec<String> = factory_update_at.iter().map(ToString::to_string).collect();
    let single = serde_json::json!({
        "version": 2,
        "devices": { device: { "factory_update_at": boundaries, "firmwares": [entry] } },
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
    let path = out.join("releases.json");
    let mut manifest = if path.is_file() {
        read(&path)?
    } else {
        serde_json::json!({ "version": 2, "devices": {} })
    };
    manifest["devices"][device] = single["devices"][device].clone();
    write(&path, &manifest)?;
    let typed: FirmwareManifest =
        serde_json::from_value(manifest).context("manifest fields do not match schema")?;
    let have = pack_assets(&typed)?
        .into_iter()
        .map(|(relative, file)| (relative, (file.sha256.clone(), file.size)))
        .collect();
    finish_pack(out, &have)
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

        let mut valid = json!({ "version": 2, "devices": { "atslite1": { "firmwares": [{
            "version": "1.2.3",
            "requires_bootloader": "0.0.0",
            "requires_netcore": 0,
            "min_desktop": "0.6.0",
            "files": { "app-a": { "sha256": "00", "size": 1 } },
        }] } } });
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
}
