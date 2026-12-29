//! The firmware pack: firmware read from a folder. Desktop installs one built from
//! its own commit; a policy may point at another.
//!
//! The folder is laid out like GitHub release downloads, so nobody has to name
//! anything by hand:
//!
//! ```text
//! releases.json                              the manifest
//! atslite1-v0.1.22/app-a.bin                 an application release carries both slots
//! atslite1-v0.1.22/app-b.bin
//! atslite1-netcore-v1/net-core.bin           the net core and bootloader releases a
//! atslite1-bootloader-v4/stage2-bootloader.bin   manifest entry refers to
//! ```
//!
//! An update writes whichever application slot the unit is not running, and cannot
//! know which until it starts, so a release is only offered when **every** file its
//! manifest entry lists is in the folder at its listed size, including the single
//! application or both relocation-specific banks. A missing or half-copied file
//! offers less rather than starting an update that cannot finish. Each file is
//! checked against its manifest hash again when it is read, as a download is.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use super::{
    FirmwareEntry, FirmwareManifest, ReleaseSource, SUPPORTED_MANIFEST_VERSION, verify_sha256,
};

/// A release left out of the offered ones, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub device: String,
    pub version: String,
    pub problems: Vec<String>,
}

/// A manifest read from a pack, with only the releases the folder can complete.
#[derive(Debug)]
pub struct Loaded {
    pub manifest: FirmwareManifest,
    pub dropped: Vec<Dropped>,
}

pub fn manifest_path(dir: &Path) -> PathBuf {
    dir.join("releases.json")
}

/// Where a file of a release is, relative to the pack.
fn relative_path(device: &str, source: ReleaseSource<'_>, filename: &str) -> PathBuf {
    PathBuf::from(source.tag(device)).join(super::asset_filename(filename))
}

/// Everything wrong with one release in this folder.
fn problems(dir: &Path, device: &str, entry: &FirmwareEntry) -> Vec<String> {
    let mut found = Vec::new();
    if entry.application_files().is_none() {
        found.push("the manifest must list app or both app-a and app-b, not mixed images".into());
    }
    let mut keys: Vec<_> = entry.files.keys().collect();
    keys.sort();
    for key in keys {
        let file = &entry.files[key];
        let Some(source) = entry.asset_source(key) else {
            continue;
        };
        let relative = relative_path(device, source, key);
        match std::fs::metadata(dir.join(&relative)) {
            Ok(meta) if meta.is_file() && meta.len() == file.size => {}
            Ok(meta) if meta.is_file() => found.push(format!(
                "{} is {} bytes, not the expected {} (an incomplete copy?)",
                relative.display(),
                meta.len(),
                file.size
            )),
            _ => found.push(format!("{} is missing", relative.display())),
        }
    }
    found
}

/// Reads the pack's manifest and keeps the releases whose files are
/// all there. Fails, saying what is missing, when no release is complete.
///
/// # Errors
/// Returns [`super::FirmwareSourceError::MissingPack`] when the manifest
/// is absent, [`super::FirmwareSourceError::Read`] when it cannot be read,
/// [`super::FirmwareSourceError::Manifest`] when JSON parsing fails,
/// [`super::FirmwareSourceError::ManifestVersion`] when its version is unsupported,
/// and [`super::FirmwareSourceError::IncompletePack`] when no release has all
/// required files at their declared sizes.
pub fn load_manifest(dir: &Path) -> Result<Loaded, super::FirmwareSourceError> {
    let path = manifest_path(dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            return Err(super::FirmwareSourceError::MissingPack {
                dir: dir.to_owned(),
                manifest: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            });
        }
        Err(source) => return Err(super::FirmwareSourceError::Read { path, source }),
    };
    let mut manifest: FirmwareManifest = serde_json::from_str(&text)
        .map_err(|source| super::FirmwareSourceError::Manifest { path, source })?;
    if manifest.version != SUPPORTED_MANIFEST_VERSION {
        return Err(super::FirmwareSourceError::ManifestVersion(
            manifest.version,
        ));
    }

    let mut dropped = Vec::new();
    for (device, device_manifest) in &mut manifest.devices {
        device_manifest.firmwares.retain(|entry| {
            let found = problems(dir, device, entry);
            if found.is_empty() {
                return true;
            }
            dropped.push(Dropped {
                device: device.clone(),
                version: entry.version.clone(),
                problems: found,
            });
            false
        });
    }
    manifest
        .devices
        .retain(|_, device| !device.firmwares.is_empty());
    dropped.sort_by(|a, b| (&a.device, &a.version).cmp(&(&b.device, &b.version)));

    if manifest.devices.is_empty() {
        // Name a few of the dropped releases so the user can see why nothing is left.
        let details = dropped
            .iter()
            .take(3)
            .map(|d| format!(" {} {}: {}.", d.device, d.version, d.problems.join("; ")))
            .collect::<Vec<_>>()
            .concat();
        return Err(super::FirmwareSourceError::IncompletePack {
            dir: dir.to_owned(),
            details,
        });
    }
    Ok(Loaded { manifest, dropped })
}

/// Reads one firmware file, bounded by its declared size, and checks its manifest hash.
///
/// # Errors
/// Returns [`super::FirmwareSourceError::Read`] if the file cannot be opened or
/// read, [`super::FirmwareSourceError::ImageSize`] if its size differs from the
/// manifest, or [`super::FirmwareSourceError::HashMismatch`] if its SHA256 differs.
pub fn read_file(
    dir: &Path,
    device: &str,
    source: ReleaseSource<'_>,
    filename: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<Vec<u8>, super::FirmwareSourceError> {
    let path = dir.join(relative_path(device, source, filename));
    let read = || -> std::io::Result<Vec<u8>> {
        let file = std::fs::File::open(&path)?;
        let mut data = Vec::new();
        file.take(expected_size.saturating_add(1))
            .read_to_end(&mut data)?;
        Ok(data)
    };
    let data = read().map_err(|source| super::FirmwareSourceError::Read { path, source })?;
    if data.len() as u64 != expected_size {
        return Err(super::FirmwareSourceError::ImageSize {
            expected: expected_size,
            actual: data.len() as u64,
        });
    }
    verify_sha256(&data, expected_sha256)?;
    Ok(data)
}

#[cfg(test)]
mod tests;
