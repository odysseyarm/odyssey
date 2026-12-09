//! Over-the-air update of a marker control board.
//!
//! This is the marker's half of the radio OTA flow: it picks the firmware
//! entry, downloads and hashes the images, and hands them to
//! [`crate::firmware::ota::send`] through [`MarkerOtaTransport`]. `send` is the
//! same session ATS Lite uses; only the transport differs (see that module for
//! the comparison).
//!
//! [`Link`] is already connected to the marker over whichever radio the user
//! picked, the host's own adapter or an Odyssey dongle; `accessories/transport.rs`
//! selects the transport. The marker has one bootloader, never updated over the radio, so
//! [`MARKER_BOOTLOADER`] is a constant rather than a version the unit reports, as ATS Lite does.

use std::time::Duration;

use odyssey_hub_common::accessory::AccessoryInfo;
use odyssey_hub_common::firmware_version::{FirmwareChannel, FirmwareVersion};
use odyssey_protocol::ota::{self, Request, Status};

use super::Link;
use crate::firmware;
use crate::firmware::ota::OtaTransport;

/// How long the marker gets to reboot after the commit and reconnect
/// reporting the new versions.
const APP_VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const RECONNECT_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The marker's bootloader version. Updating it needs SWD, and `cargo xtask
/// firmware` only publishes marker entries that require exactly this version.
const MARKER_BOOTLOADER: semver::Version = semver::Version::new(1, 0, 0);

/// Updates the connected marker to the firmware the manifest offers it.
///
/// Errors are user-facing text.
pub(super) async fn update(
    link: &mut Link,
    info: &AccessoryInfo,
    desktop_version: &semver::Version,
) -> Result<String, String> {
    let status = read_status(link).await?;
    if status.supported == 0 {
        return Err(
            "Marker firmware does not support OTA; connect this marker by USB first".into(),
        );
    }

    let manifest = firmware::load_manifest()
        .map_err(|error| format!("Could not load firmware manifest: {error}"))?;
    let entry = firmware::select_firmware(
        &manifest,
        "marker-control-board",
        desktop_version,
        status.netcore_release,
    )
    .offered
    .ok_or_else(|| "No marker firmware is installable; connect this marker by USB".to_string())?
    .clone();
    let installed = link
        .marker_firmware_version()
        .parse::<FirmwareVersion>()
        .ok();
    let bundled = entry
        .version
        .parse::<FirmwareVersion>()
        .map_err(|_unreadable| format!("Marker firmware version {} is invalid", entry.version))?;
    match radio_plan(installed, &bundled) {
        RadioPlan::Install => {}
        RadioPlan::Current => return Ok(format!("Marker firmware is up to date ({bundled})")),
        RadioPlan::Newer(installed) => {
            return Err(format!(
                "This marker runs firmware {installed}, newer than the {bundled} this Odyssey app carries; update Odyssey instead"
            ));
        }
    }
    if entry.requires_bootloader > MARKER_BOOTLOADER {
        return Err(format!(
            "Marker firmware requires bootloader {}; connect this marker by USB",
            entry.requires_bootloader
        ));
    }

    let app_file = entry
        .files
        .get("app")
        .ok_or_else(|| "Marker manifest is missing app image".to_string())?;
    let app = firmware::read_firmware(
        "marker-control-board",
        firmware::ReleaseSource::Application {
            version: &entry.version,
        },
        "app",
        &app_file.sha256,
        app_file.size,
    )
    .map_err(|error| format!("Could not read verified marker app: {error}"))?;

    let netcore_file = entry.files.get("net-core");
    let netcore = if let Some(file) = netcore_file.filter(|file| {
        file.release
            .is_some_and(|release| release > status.netcore_release)
    }) {
        Some(
            firmware::read_firmware(
                "marker-control-board",
                firmware::ReleaseSource::Application {
                    version: &entry.version,
                },
                "net-core",
                &file.sha256,
                file.size,
            )
            .map_err(|error| format!("Could not read verified marker net-core: {error}"))?,
        )
    } else {
        None
    };
    let app_version = bundled;
    let app_image = firmware::ota::VerifiedImage {
        bytes: &app,
        manifest: app_file,
    };
    let netcore_image = netcore
        .as_ref()
        .zip(netcore_file)
        .map(|(bytes, manifest)| firmware::ota::VerifiedImage { bytes, manifest });
    let mut transport = MarkerOtaTransport { link, info };
    firmware::ota::send(
        &mut transport,
        firmware::ota::LinkMtu::Marker,
        &entry,
        firmware::ota::Images {
            device_type: "marker-control-board",
            application: Some(app_image),
            app_a: None,
            app_b: None,
            netcore: netcore_image,
            app_version,
            known_bootloader_floor: &MARKER_BOOTLOADER,
        },
    )
    .await
    .map_err(|error| format!("{error}; USB recovery required for this same marker"))?;
    Ok(format!("Marker updated to {}", entry.version))
}

struct MarkerOtaTransport<'a> {
    link: &'a mut Link,
    info: &'a AccessoryInfo,
}

impl OtaTransport for MarkerOtaTransport<'_> {
    fn exchange(
        &mut self,
        frame: &[u8],
    ) -> impl Future<Output = Result<[u8; ota::STATUS_LEN], String>> {
        self.link.marker_ota_exchange(frame)
    }

    fn max_frame(&self) -> usize {
        self.link.marker_ota_frame()
    }

    async fn verify_reconnected(
        &mut self,
        app_version: &FirmwareVersion,
        netcore_release: u16,
    ) -> Result<bool, String> {
        let deadline = tokio::time::Instant::now() + APP_VERSION_TIMEOUT;
        loop {
            let _ = self.link.disconnect(false).await;
            tokio::time::sleep(RECONNECT_RETRY_DELAY).await;
            if self.link.connect_for_update(self.info).await.is_ok()
                && let Ok(status) = read_status(self.link).await
                && self
                    .link
                    .marker_firmware_version()
                    .parse::<FirmwareVersion>()
                    .ok()
                    == Some(*app_version)
                && status.netcore_release == netcore_release
            {
                return Ok(true);
            }
            if tokio::time::Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }
}

async fn read_status(link: &mut Link) -> Result<Status, String> {
    let mut frame = [0; ota::MAX_FRAME];
    let len = Request::Query
        .encode(&mut frame)
        .map_err(|error| error.to_string())?;
    let bytes = link.marker_ota_exchange(&frame[..len]).await?;
    Status::decode(&bytes).map_err(|error| error.to_string())
}

#[derive(Debug, PartialEq, Eq)]
enum RadioPlan {
    Install,
    Current,
    Newer(FirmwareVersion),
}

/// What a radio update does with `bundled` on a marker reporting `installed`. A marker
/// with no readable identity, or a local Dev build, takes the bundle.
fn radio_plan(installed: Option<FirmwareVersion>, bundled: &FirmwareVersion) -> RadioPlan {
    match installed {
        Some(installed) if installed.channel != FirmwareChannel::Dev => {
            match installed.cmp(bundled) {
                std::cmp::Ordering::Equal => RadioPlan::Current,
                std::cmp::Ordering::Greater => RadioPlan::Newer(installed),
                std::cmp::Ordering::Less => RadioPlan::Install,
            }
        }
        _ => RadioPlan::Install,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_compares_full_identities() {
        let v = |text: &str| text.parse::<FirmwareVersion>().unwrap();
        let bundled = v("0.1.4-nightly.20261210.t103752.gf6829a8826cc");
        let older_nightly = v("0.1.4-nightly.20261209.t010000.g000000000001");
        let newer_nightly = v("0.1.4-nightly.20261211.t010000.g000000000002");
        assert_eq!(
            radio_plan(Some(older_nightly), &bundled),
            RadioPlan::Install
        );
        assert_eq!(radio_plan(Some(bundled), &bundled), RadioPlan::Current);
        assert_eq!(
            radio_plan(Some(newer_nightly), &bundled),
            RadioPlan::Newer(newer_nightly)
        );
        assert_eq!(
            radio_plan(Some(v("0.1.5")), &bundled),
            RadioPlan::Newer(v("0.1.5"))
        );
        assert_eq!(
            radio_plan(Some(v("9.9.9-dev")), &bundled),
            RadioPlan::Install
        );
        assert_eq!(radio_plan(None, &bundled), RadioPlan::Install);
    }
}
