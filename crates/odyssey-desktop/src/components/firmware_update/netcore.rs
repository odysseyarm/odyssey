//! The net core (BLE controller) step of a DFU update: writing the image, waiting for the copy
//! into net flash, and checking the version the device then reports.

use std::future;
use std::time::Duration;

use backon::Retryable as _;
use eros::Context as _;
use odyssey_hub_common::config::UpdateImage;
use odyssey_hub_common::device::Device;
use odyssey_hub_server::firmware;

use super::dfu_session::{DfuSession, Flashed};
use super::downloads::ReleaseImage;
use super::poll_window::{NotYet, poll_window};
use super::update_manager::{FirmwareUpdateManager, semver_of};
use super::update_state::FirmwareUpdateState;

/// How long the net core gets to report the version that was just written.
///
/// The application only learns the version once its BLE controller has
/// answered, and the server's own probe retries for about half a minute after
/// the device reconnects, so this has to outlast both.
const NETCORE_REPORT_TIMEOUT: Duration = Duration::from_secs(60);

const NETCORE_REPORT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// How long the net core bootloader and the stage2 bootloader get to finish a
/// net core update and bring the device back into DFU mode. Stage2 itself gives
/// the copy up to two minutes before it resets to retry, so this has to outlast
/// that.
const NETCORE_INSTALL_TIMEOUT: Duration = Duration::from_secs(150);

/// How long the device may keep enumerating as a bootloader after the net core
/// download completes before it counts as never having reset to start the copy.
const NETCORE_RESET_TIMEOUT: Duration = Duration::from_secs(20);

fn netcore_not_reported(published: &semver::Version) -> eros::ErrorUnion {
    eros::error!(
        "Couldn't confirm Bluetooth firmware version {published}. Bluetooth may be unavailable. Leave it plugged in and try again."
    )
}

/// The net core version the hub last read from a device that is in application
/// mode, `None` while the device is absent or has no control connection.
/// An unreadable version reports as `0.0.0`.
fn reported_netcore_version(devices: &[Device], uuid: [u8; 6]) -> Option<semver::Version> {
    devices
        .iter()
        .find(|d| d.uuid == uuid && d.control)
        .map(|d| semver_of(d.netcore_version).unwrap_or(semver::Version::new(0, 0, 0)))
}

/// Polls the hub's device list until the net core reports exactly `published`.
///
/// The hub rereads the version each time the device reconnects, so a reading
/// from before the reset can only be a mismatch, never a false match: the old
/// version differs from the one just written, and a device with no answer reads `0.0.0`.
pub(super) async fn wait_for_netcore_version(
    manager: &FirmwareUpdateManager,
    uuid: [u8; 6],
    published: &semver::Version,
) -> eros::Result<()> {
    let mut last = None;
    let backoff = poll_window(NETCORE_REPORT_TIMEOUT, NETCORE_REPORT_POLL_INTERVAL);
    tokio::time::sleep(NETCORE_REPORT_POLL_INTERVAL).await;
    let reported = (|| {
        let reading = reported_netcore_version(&manager.devices(), uuid);
        if let Some(now) = &reading {
            last = Some(now.clone());
        }
        future::ready(match reading {
            Some(now) if firmware::netcore_took_update(&now, published) => Ok(now),
            _ => Err(NotYet),
        })
    })
    .retry(backoff)
    .await;
    if let Ok(now) = reported {
        tracing::info!("Net core now reports version {}", now);
        return Ok(());
    }
    tracing::warn!(
        "Net core did not report version {} (last reading: {:?})",
        published,
        last
    );
    Err(netcore_not_reported(published))
}

impl DfuSession<'_> {
    /// Writes the net core image and waits for the device to be back in DFU mode.
    ///
    /// Completing the download only means the bootloader has the image staged. The
    /// device resets, and the stage2 bootloader starts the net core bootloader,
    /// which copies the image into net flash. Stage2 treats every outcome of that
    /// copy alike. The application's DFU request is still pending afterwards, so the
    /// device returns to DFU mode and stays there until an application is written.
    /// The caller continues in that same DFU session without detaching again. Nothing
    /// reports the net core while the device is in the bootloader, so whether the
    /// copy took is only readable once the new application runs.
    ///
    /// Stage2 refuses the write while stage1 has not confirmed the running stage2. The
    /// result is then [`Flashed::Refused`] and the device stays in DFU mode untouched.
    pub(super) async fn flash_netcore(&self, image: &ReleaseImage) -> eros::Result<Flashed> {
        self.enter_dfu().await?;

        let alt = firmware::find_netcore_alt_for_device(&self.uuid, self.vid, self.pid)
            .context("The net core cannot be updated over DFU")?;
        tracing::info!(
            "Updating net core to version {} on alt {}",
            image.version,
            alt
        );
        let flashed = self
            .flash_staged(
                "NET",
                alt,
                &image.data,
                &image.metadata,
                "Bluetooth firmware installation",
                |progress, total| FirmwareUpdateState::FlashingNetCore { progress, total },
            )
            .await?;
        if flashed == Flashed::Refused {
            return Ok(Flashed::Refused);
        }

        self.set_state(FirmwareUpdateState::InstallingNetCore);
        tracing::info!(
            "Waiting for the device to copy the net core image and return to DFU mode..."
        );
        // The bootloader may still be enumerating for a moment after the download,
        // and that stale enumeration would satisfy the wait below at once, sending
        // the application image into a device that is about to reset.
        if !self.wait_for_bootloader_reset(NETCORE_RESET_TIMEOUT).await {
            eros::bail!(
                "It didn't restart within {} seconds after receiving the Bluetooth firmware. \
                 Leave it plugged in and try again.",
                NETCORE_RESET_TIMEOUT.as_secs()
            );
        }
        self.return_to_dfu(NETCORE_INSTALL_TIMEOUT)
            .await
            .with_context(|| {
                format!(
                    "It didn't come back within {} seconds after the Bluetooth update. \
                     Leave it plugged in and try again.",
                    NETCORE_INSTALL_TIMEOUT.as_secs()
                )
            })?;
        tracing::info!("Device is back in DFU mode");
        self.mark_written(UpdateImage::NetCore);
        Ok(Flashed::Written)
    }
}
