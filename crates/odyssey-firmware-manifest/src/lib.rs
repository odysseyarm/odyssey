//! Typed view of the firmware pack manifest and the release asset naming.
//!
//! The manifest is JSON with one list of releases per device type.
//! `odyssey_hub_server::firmware` selects and reads from it and the desktop
//! update UI reads it through the same types, so a missing required field is
//! rejected in one place. Unknown fields are ignored on read; a caller that
//! rewrites the manifest keeps the source JSON.
//!
//! `firmware/releases.md` describes how releases and their packs are produced.

use std::collections::HashMap;

use serde::Deserialize;

/// Firmware pack manifest. Deserialization enforces required fields while callers may retain
/// the original JSON to preserve metadata this version does not interpret.
#[derive(Debug, Clone, Deserialize)]
pub struct FirmwareManifest {
    pub version: u32,
    pub devices: HashMap<String, DeviceManifest>,
}

/// Releases of one device type, newest first.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceManifest {
    pub firmwares: Vec<FirmwareEntry>,
    /// Stage2 versions a unit cannot cross by an ordinary update: crossing one
    /// needs a factory update over SWD. See [`installable_without_factory_update`].
    #[serde(default)]
    pub factory_update_at: Vec<semver::Version>,
}

/// One firmware release and what a unit needs before it can install it.
///
/// The floors are the compatibility claims; `firmware/releases.md`
/// says how each is set. For ATS Lite, `requires_bootloader` is the floor that
/// gates Bluetooth updates; see `RADIO_OTA_MIN_BOOTLOADER` in odyssey-desktop's
/// `firmware_update/update_manager.rs`.
#[derive(Debug, Clone, Deserialize)]
pub struct FirmwareEntry {
    pub version: String,
    /// Lowest bootloader this application runs on. `0.0.0` means no floor.
    pub requires_bootloader: semver::Version,
    /// Lowest net core the unit must already be running. `0.0.0` means no floor.
    pub requires_netcore: semver::Version,
    /// Oldest Odyssey Desktop that may install this release.
    pub min_desktop: String,
    /// Assets by role: `app`, `app-a`/`app-b`, `net-core`, `stage2-bootloader`,
    /// or the vendor-specific `bridge-*` and `bootloader-*` ZIPs for dongles.
    pub files: HashMap<String, FileEntry>,
    /// Publication timestamp, when the entry has one. Hosts do not read it.
    #[serde(default)]
    pub released: Option<String>,
}

/// A release asset, identified by its SHA-256 and size. Downloads are accepted
/// only if both match.
#[derive(Debug, Clone, Deserialize)]
pub struct FileEntry {
    pub sha256: String,
    pub size: u64,
    /// Version of a bootloader or net-core asset.
    #[serde(default)]
    pub version: Option<semver::Version>,
}

/// Whether `entry` may install on a unit reporting `actual_bootloader`, given
/// the device type's factory-update boundaries.
///
/// A boundary `b` blocks the install when
/// `min(actual, req) < b <= max(actual, req)`, where `req` is the entry's
/// `requires_bootloader` and an unknown `actual` counts as `0.0.0`. Crossing a
/// boundary in either direction needs a factory update over SWD.
pub fn installable_without_factory_update(
    factory_update_at: &[semver::Version],
    entry: &FirmwareEntry,
    actual_bootloader: Option<&semver::Version>,
) -> bool {
    let zero = semver::Version::new(0, 0, 0);
    let actual = actual_bootloader.unwrap_or(&zero);
    let req = &entry.requires_bootloader;
    let (low, high) = if actual <= req {
        (actual, req)
    } else {
        (req, actual)
    };
    !factory_update_at.iter().any(|b| low < b && b <= high)
}

impl FirmwareEntry {
    pub fn version_parts(&self) -> Option<[u32; 3]> {
        let version = semver::Version::parse(&self.version).ok()?;
        Some([
            u32::try_from(version.major).ok()?,
            u32::try_from(version.minor).ok()?,
            u32::try_from(version.patch).ok()?,
        ])
    }

    /// The application images this release carries: a lone `app` for a
    /// single-image device, or the `app-a`/`app-b` pair for a dual-bank one.
    /// `None` for any other combination, including an `app` next to a net core
    /// or a stage2 bootloader.
    pub fn application_files(&self) -> Option<impl Iterator<Item = (&'static str, &FileEntry)>> {
        let files = match (
            self.files.get("app"),
            self.files.get("app-a"),
            self.files.get("app-b"),
        ) {
            (Some(app), None, None)
                if self.requires_netcore == semver::Version::new(0, 0, 0)
                    && !self.files.contains_key("net-core")
                    && !self.files.contains_key("stage2-bootloader") =>
            {
                [Some(("app", app)), None]
            }
            (None, Some(a), Some(b)) => [Some(("app-a", a)), Some(("app-b", b))],
            _ => return None,
        };
        Some(files.into_iter().flatten())
    }

    /// Select the release containing a declared asset.
    pub fn asset_source(&self, key: &str) -> Option<ReleaseSource<'_>> {
        let file = self.files.get(key)?;
        match key {
            "net-core" => file
                .version
                .as_ref()
                .map(|version| ReleaseSource::NetCore { version }),
            "stage2-bootloader" => file
                .version
                .as_ref()
                .map(|version| ReleaseSource::Bootloader { version }),
            key if key.starts_with("bridge-") || key.starts_with("bootloader-") => {
                Some(ReleaseSource::Bootloader {
                    version: &self.requires_bootloader,
                })
            }
            _ => Some(ReleaseSource::Application {
                version: &self.version,
            }),
        }
    }
}

/// Release asset file name for a manifest key.
pub fn asset_filename(key: &str) -> String {
    let extension = if key.starts_with("bridge-") || key.starts_with("bootloader-") {
        "zip"
    } else {
        "bin"
    };
    format!("{key}.{extension}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseSource<'a> {
    Application { version: &'a str },
    Bootloader { version: &'a semver::Version },
    NetCore { version: &'a semver::Version },
}

impl ReleaseSource<'_> {
    /// Preserve historical counter tags for shipped bootloaders and net cores.
    pub fn tag(&self, device_type: &str) -> String {
        match self {
            Self::Application { version } => format!("{device_type}-v{version}"),
            Self::Bootloader { version } if device_type == "dongle" => {
                format!("{device_type}-bootloader-v{version}")
            }
            Self::Bootloader { version } => {
                match legacy_parts(version).and_then(odyssey_version::legacy_bootloader_counter) {
                    Some(counter) => format!("{device_type}-bootloader-v{counter}"),
                    None => format!("{device_type}-bootloader-v{version}"),
                }
            }
            Self::NetCore { version } => {
                match legacy_parts(version).and_then(odyssey_version::legacy_netcore_counter) {
                    Some(counter) => format!("{device_type}-netcore-v{counter}"),
                    None => format!("{device_type}-netcore-v{version}"),
                }
            }
        }
    }
}

fn legacy_parts(version: &semver::Version) -> Option<[u32; 3]> {
    if !version.pre.is_empty() || !version.build.is_empty() {
        return None;
    }
    Some([
        u32::try_from(version.major).ok()?,
        u32::try_from(version.minor).ok()?,
        u32::try_from(version.patch).ok()?,
    ])
}

#[cfg(test)]
mod tests {
    use super::{
        FirmwareEntry, FirmwareManifest, ReleaseSource, asset_filename,
        installable_without_factory_update,
    };

    fn release(requires_bootloader: &str) -> FirmwareEntry {
        serde_json::from_value(serde_json::json!({
            "version": "2.0.0",
            "requires_bootloader": requires_bootloader,
            "requires_netcore": "0.0.0",
            "min_desktop": "0.1.0",
            "files": {}
        }))
        .expect("valid release")
    }

    #[test]
    fn factory_update_boundary_rule() {
        let v = |s: &str| semver::Version::parse(s).expect("valid version");
        let b = [v("0.0.6")];
        // (boundaries, required, actual, installable)
        let cases: [(&[semver::Version], &str, Option<&str>, bool); 8] = [
            (&b, "0.0.5", Some("0.0.3"), true),  // both below
            (&b, "0.0.6", Some("0.0.6"), true),  // at boundary, same side
            (&b, "0.0.6", Some("0.0.7"), true),  // both at or above
            (&b, "0.0.6", Some("0.0.5"), false), // upward across
            (&b, "0.0.5", Some("0.0.6"), false), // downward across
            (&b, "0.0.6", None, false),          // unknown actual is 0.0.0
            (&b, "0.0.0", None, true),
            (&[], "0.0.6", Some("0.0.1"), true), // no boundaries
        ];
        for (boundaries, req, actual, ok) in cases {
            let actual = actual.map(v);
            assert_eq!(
                installable_without_factory_update(boundaries, &release(req), actual.as_ref()),
                ok,
                "req {req} actual {actual:?}"
            );
        }
    }

    #[test]
    fn typed_manifest_requires_update_floors_and_accepts_unknown_metadata() {
        let manifest: FirmwareManifest = serde_json::from_value(serde_json::json!({
            "version": 2,
            "future_metadata": true,
            "devices": { "unit": { "firmwares": [{
                "version": "1.2.3",
                "requires_bootloader": "0.0.0",
                "requires_netcore": "0.0.0",
                "min_desktop": "0.1.0",
                "files": { "app": { "sha256": "abc", "size": 1, "future": "kept by source JSON" } }
            }] } }
        }))
        .expect("valid manifest retains forward-compatible parsing");
        assert_eq!(manifest.version, 2);
        serde_json::from_value::<FirmwareManifest>(serde_json::json!({
            "version": 2,
            "devices": { "unit": { "firmwares": [{ "version": "1.2.3", "files": {} }] } }
        }))
        .unwrap_err();
    }

    #[test]
    fn release_tags_share_application_netcore_and_bootloader_alias_rules() {
        assert_eq!(
            ReleaseSource::Application { version: "1.2.3" }.tag("unit"),
            "unit-v1.2.3"
        );
        let netcore = semver::Version::new(0, 0, 2);
        assert_eq!(
            ReleaseSource::NetCore { version: &netcore }.tag("unit"),
            "unit-netcore-v2"
        );
        let netcore = semver::Version::new(0, 1, 0);
        assert_eq!(
            ReleaseSource::NetCore { version: &netcore }.tag("unit"),
            "unit-netcore-v0.1.0"
        );
        let version = semver::Version::parse("0.0.4").expect("valid semver");
        assert_eq!(
            ReleaseSource::Bootloader { version: &version }.tag("unit"),
            "unit-bootloader-v4"
        );
        assert_eq!(
            ReleaseSource::Bootloader { version: &version }.tag("dongle"),
            "dongle-bootloader-v0.0.4"
        );
        let version = semver::Version::parse("0.0.4-rc.1").expect("valid semver");
        assert_eq!(
            ReleaseSource::Bootloader { version: &version }.tag("unit"),
            "unit-bootloader-v0.0.4-rc.1"
        );
    }

    #[test]
    fn firmware_entry_reports_version_and_dual_bank_layout() {
        let entry: FirmwareEntry = serde_json::from_value(serde_json::json!({
            "version": "1.2.3",
            "requires_bootloader": "0.0.0",
            "requires_netcore": "0.0.0",
            "min_desktop": "0.1.0",
            "files": {
                "app-a": { "sha256": "a", "size": 1 },
                "app-b": { "sha256": "b", "size": 1 }
            }
        }))
        .expect("valid firmware entry");
        assert_eq!(entry.version_parts(), Some([1, 2, 3]));
        let files: Vec<_> = entry
            .application_files()
            .expect("dual-bank images")
            .map(|(key, _)| key)
            .collect();
        assert_eq!(files, ["app-a", "app-b"]);
    }

    #[test]
    fn provisioning_assets_are_zip_and_other_assets_are_bin() {
        for (key, expected) in [
            ("app", "app.bin"),
            ("dfu-fanstel", "dfu-fanstel.bin"),
            ("bridge-fanstel", "bridge-fanstel.zip"),
            ("bootloader-laird", "bootloader-laird.zip"),
            ("bootloader", "bootloader.bin"),
        ] {
            assert_eq!(asset_filename(key), expected, "{key:?}");
        }
    }
}
