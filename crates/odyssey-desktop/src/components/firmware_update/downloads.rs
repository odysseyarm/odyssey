//! Reads and checks every image an update writes, before the device is detached.

use std::collections::HashMap;

use eros::Context as _;
use odyssey_hub_server::firmware::{self, FileEntry, FirmwareEntry, UpdateStep};

/// An application image and metadata needed by its DFU target.
pub(super) struct DfuImage {
    pub(super) data: Vec<u8>,
    pub(super) metadata: firmware::DfuMetadata,
}

pub(super) struct ReleaseImage {
    pub(super) data: Vec<u8>,
    pub(super) version: semver::Version,
    pub(super) metadata: firmware::DfuMetadata,
}

pub(super) struct BootloaderImage {
    pub(super) data: Vec<u8>,
    pub(super) version: semver::Version,
    pub(super) metadata: firmware::DfuMetadata,
}

/// Everything an update writes, fetched before the device is touched.
pub(super) struct Downloads {
    pub(super) netcore: Option<ReleaseImage>,
    /// Application images by manifest file name (`app` or `app-a` and `app-b`).
    pub(super) applications: HashMap<&'static str, DfuImage>,
    pub(super) bootloader: Option<BootloaderImage>,
}

fn component(
    device_type: &str,
    role: &str,
    requires_bootloader: &semver::Version,
) -> Option<firmware::DfuComponent> {
    use firmware::DfuComponent;
    let secure = device_type == "atslite1" && requires_bootloader >= &semver::Version::new(0, 0, 6);
    match (device_type, role, secure) {
        ("atslite1", "app", true) => Some(DfuComponent::Lite1SecureApp),
        ("atslite1", "net-core", true) => Some(DfuComponent::Lite1SecureNetCore),
        ("atslite1", "stage2-bootloader", true) => Some(DfuComponent::Lite1SecureBootloader),
        ("atslite1", "app", false) => Some(DfuComponent::Lite1App),
        ("atslite1", "net-core", false) => Some(DfuComponent::Lite1NetCore),
        ("atslite1", "stage2-bootloader", false) => Some(DfuComponent::Lite1Bootloader),
        ("legacy-atslite1", "app", _) => Some(DfuComponent::LegacyAtsliteApp),
        ("legacy-atslite1", "net-core", _) => Some(DfuComponent::LegacyAtsliteNetCore),
        ("legacy-atslite1", "stage2-bootloader", _) => Some(DfuComponent::LegacyAtsliteBootloader),
        ("marker-control-board", "app", _) => Some(DfuComponent::MarkerApp),
        _ => None,
    }
}

/// Net-core file and its published version.
pub(super) fn published_release<'a>(
    entry: &'a FirmwareEntry,
    name: &str,
) -> Option<(&'a FileEntry, &'a semver::Version)> {
    let file = entry.files.get(name)?;
    Some((file, file.version.as_ref()?))
}

fn read_image(
    device_type: &str,
    source: firmware::ReleaseSource<'_>,
    name: &str,
    file: &FileEntry,
) -> eros::Result<Vec<u8>> {
    let data = firmware::read_firmware(device_type, source, name, &file.sha256, file.size)
        .with_context(|| format!("Reading {name} failed"))?;
    validate_image_size(name, data.len(), file.size)?;
    Ok(data)
}

/// A matching hash does not make an empty image flashable or reconcile a bad
/// manifest size. Reject both before any update can detach the device.
fn validate_image_size(name: &str, actual: usize, expected: u64) -> eros::Result<()> {
    if actual == 0 {
        eros::bail!("A firmware file is empty. Contact Odyssey support. ({name})");
    }
    if actual as u64 != expected {
        eros::bail!(
            "A firmware file is the wrong size. Contact Odyssey support. ({name}: {actual} bytes, expected {expected})"
        );
    }
    Ok(())
}

impl Downloads {
    /// Reads every image the update may write, before anything detaches the device.
    ///
    /// Which bank to write is only readable once the bootloader is running, so
    /// both candidates are read up front. Detaching is the point of no return: the
    /// app marks the boot state for DFU before resetting, and only a completed
    /// update clears that mark, so a read that fails after the detach leaves the
    /// device in the bootloader across every later reboot. The same holds for the
    /// net core image, so every read happens before the first detach.
    pub(super) fn fetch(
        device_type: &str,
        entry: &FirmwareEntry,
        steps: &[UpdateStep],
        include_netcore: bool,
    ) -> eros::Result<Self> {
        let application_files = entry.application_files().ok_or_else(|| {
            eros::error!(
                "This update has the wrong set of firmware files. Contact Odyssey support."
            )
        })?;
        let netcore = match published_release(entry, "net-core") {
            Some((file, version))
                if include_netcore || steps.contains(&UpdateStep::FlashNetCore) =>
            {
                tracing::info!("Downloading net-core version {}", version);
                let data = read_image(
                    device_type,
                    firmware::ReleaseSource::NetCore { version },
                    "net-core",
                    file,
                )?;
                Some(ReleaseImage {
                    data,
                    version: version.clone(),
                    metadata: firmware::DfuMetadata {
                        component: component(device_type, "net-core", &entry.requires_bootloader)
                            .ok_or_else(|| {
                            eros::error!("The Bluetooth firmware doesn't fit this device. Contact Odyssey support. ({device_type})")
                        })?,
                        requires_bootloader: entry.requires_bootloader.clone(),
                    },
                })
            }
            _ => None,
        };

        let mut applications = HashMap::new();
        for (slot_file, file) in application_files {
            tracing::info!("Downloading {} for {}", slot_file, entry.version);
            let data = read_image(
                device_type,
                firmware::ReleaseSource::Application {
                    version: &entry.version,
                },
                slot_file,
                file,
            )?;
            applications.insert(
                slot_file,
                DfuImage {
                    data,
                    metadata: firmware::DfuMetadata {
                        component: component(device_type, "app", &entry.requires_bootloader)
                            .ok_or_else(|| {
                                eros::error!("The firmware doesn't fit this device. Contact Odyssey support. ({device_type})")
                            })?,
                        requires_bootloader: entry.requires_bootloader.clone(),
                    },
                },
            );
        }

        let bootloader = entry
            .files
            .get("stage2-bootloader")
            .and_then(|file| file.version.as_ref().map(|version| (file, version)));
        let bootloader = match bootloader {
            Some((file, version)) => {
                tracing::info!("Release carries stage2 bootloader version {}", version);
                let data = read_image(
                    device_type,
                    firmware::ReleaseSource::Bootloader { version },
                    "stage2-bootloader",
                    file,
                )?;
                Some(BootloaderImage {
                    data,
                    version: version.clone(),
                    metadata: firmware::DfuMetadata {
                        component: component(
                            device_type,
                            "stage2-bootloader",
                            &entry.requires_bootloader,
                        )
                        .ok_or_else(|| {
                            eros::error!("The update mode file doesn't fit this device. Contact Odyssey support. ({device_type})")
                        })?,
                        requires_bootloader: entry.requires_bootloader.clone(),
                    },
                })
            }
            None => None,
        };

        Ok(Self {
            netcore,
            applications,
            bootloader,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_mis_sized_images_cannot_reach_the_device() {
        assert!(validate_image_size("app-a", 0, 0).is_err());
        assert!(validate_image_size("app-a", 2, 3).is_err());
        assert!(validate_image_size("app-a", 4, 3).is_err());
        validate_image_size("app-a", 3, 3).unwrap();
    }

    #[test]
    fn missing_bank_is_not_installable() {
        for present in ["app-a", "app-b"] {
            let entry = FirmwareEntry {
                version: "1.0.0".into(),
                requires_bootloader: semver::Version::new(0, 0, 0),
                requires_netcore: semver::Version::new(0, 0, 0),
                min_desktop: "0.6.0".into(),
                files: HashMap::from([(
                    present.into(),
                    FileEntry {
                        sha256: "unused".into(),
                        size: 1,
                        version: None,
                    },
                )]),
                released: None,
            };
            assert!(
                entry.application_files().is_none(),
                "A release with only {present} cannot cover both possible inactive banks"
            );
        }
    }
    #[test]
    fn ats_lite_floor_of_0_0_6_selects_secure_roles() {
        let old = semver::Version::new(0, 0, 5);
        let headed = semver::Version::new(0, 0, 6);
        assert_eq!(
            component("marker-control-board", "app", &old),
            Some(firmware::DfuComponent::MarkerApp)
        );
        assert_eq!(
            component("atslite1", "app", &old),
            Some(firmware::DfuComponent::Lite1App)
        );
        assert_eq!(
            component("atslite1", "app", &headed),
            Some(firmware::DfuComponent::Lite1SecureApp)
        );
    }
}
