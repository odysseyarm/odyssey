//! One device driven through USB DFU: detaching into the bootloader, writing images with
//! progress, and waiting for the device to come back.

use std::time::{Duration, Instant};

use backon::Retryable as _;
use eros::Context as _;
use odyssey_hub_common::config::UpdateImage;
use odyssey_hub_server::firmware;

use super::poll_window::{poll_window, ready};
use super::update_manager::FirmwareUpdateManager;
use super::update_state::FirmwareUpdateState;

/// How long a detached device gets to show up as a DFU bootloader.
const DFU_ENUMERATION_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the flashing task publishes the byte count it has seen.
const PROGRESS_PUBLISH_INTERVAL: Duration = Duration::from_millis(100);
const APP_MODE_POLL_INTERVAL: Duration = Duration::from_millis(200);
const BOOTLOADER_RESET_POLL_INTERVAL: Duration = Duration::from_millis(100);
const RETURN_TO_DFU_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// What became of a write to the net-core and bootloader staging area. Stage2 refuses it
/// until stage1 has confirmed the running stage2, which only the booted application does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flashed {
    Written,
    Refused,
}

/// One device being driven through DFU, and where its progress is published.
#[derive(Clone, Copy)]
pub(super) struct DfuSession<'a> {
    pub(super) manager: &'a FirmwareUpdateManager,
    pub(super) uuid: [u8; 6],
    pub(super) vid: u16,
    pub(super) pid: u16,
}

impl DfuSession<'_> {
    pub(super) fn set_state(&self, state: FirmwareUpdateState) {
        self.manager.set_state(self.uuid, state);
    }

    /// Notes in the unit's update record that `image` is written.
    pub(super) fn mark_written(&self, image: UpdateImage) {
        self.manager.records().mark_written(self.uuid, image);
    }

    /// Polls until the device enumerates in application mode. Returns `false` on timeout.
    pub(super) async fn wait_for_app_mode(&self, timeout: Duration) -> bool {
        let backoff = poll_window(timeout, APP_MODE_POLL_INTERVAL);
        tokio::time::sleep(APP_MODE_POLL_INTERVAL).await;
        (|| async {
            ready(firmware::is_device_in_app_mode(
                &self.uuid, self.vid, self.pid,
            ))
        })
        .retry(backoff)
        .await
        .is_ok()
    }

    /// Puts the device into DFU mode, detaching it first when it is running its
    /// application.
    pub(super) async fn enter_dfu(&self) -> eros::Result<()> {
        // The application also exposes a DFU interface (for the runtime descriptor
        // that takes the detach), so only the DFU-mode protocol means the bootloader
        // is already running and waiting for a download. It enumerates under its own
        // product id, which is why the application's id alone cannot find it.
        let already_in_dfu = firmware::is_device_in_dfu_mode(&self.uuid, self.vid, self.pid);

        if already_in_dfu {
            tracing::info!(
                "Device {:02x?} is already in DFU mode, skipping detach",
                self.uuid
            );
            return Ok(());
        }

        tracing::info!(
            "Sending DFU detach to {:04x}:{:04x} (uuid {:02x?})",
            self.vid,
            self.pid,
            self.uuid
        );
        self.set_state(FirmwareUpdateState::Detaching);
        firmware::send_dfu_detach(&self.uuid, self.vid, self.pid)
            .await
            .context("DFU detach failed")?;

        tracing::info!("Waiting for device to enter DFU mode");
        self.set_state(FirmwareUpdateState::WaitingForDfu);
        firmware::wait_for_dfu_device(&self.uuid, self.vid, self.pid, DFU_ENUMERATION_TIMEOUT)
            .await
            .context("Device did not enter DFU mode")?;
        Ok(())
    }

    /// Writes one image to a DFU alt setting, publishing progress as it goes. A refusal
    /// by the bootloader is an error.
    pub(super) async fn flash_with_progress(
        &self,
        slot: &str,
        alt: u8,
        data: &[u8],
        metadata: &firmware::DfuMetadata,
        what: &str,
        progress_state: fn(usize, usize) -> FirmwareUpdateState,
    ) -> eros::Result<()> {
        match self
            .flash_staged(slot, alt, data, metadata, what, progress_state)
            .await?
        {
            Flashed::Written => Ok(()),
            Flashed::Refused => {
                eros::bail!("{what} failed. Update mode refused the write. Try again.")
            }
        }
    }

    /// Writes one image to a DFU alt setting, publishing progress as it goes. The caller
    /// handles [`Flashed::Refused`], which leaves the unit in update mode untouched.
    pub(super) async fn flash_staged(
        &self,
        slot: &str,
        alt: u8,
        data: &[u8],
        metadata: &firmware::DfuMetadata,
        what: &str,
        progress_state: fn(usize, usize) -> FirmwareUpdateState,
    ) -> eros::Result<Flashed> {
        let total_size = data.len();
        self.set_state(progress_state(0, total_size));

        // Publish from the transfer callback itself. A detached polling task can
        // outlive cancellation or race the next phase even after being aborted.
        let mut final_progress = 0;
        let mut last_publish = Instant::now();
        let progress_callback = |bytes_written: usize, _total: usize| {
            final_progress = bytes_written;
            if bytes_written >= total_size || last_publish.elapsed() >= PROGRESS_PUBLISH_INTERVAL {
                self.set_state(progress_state(bytes_written, total_size));
                last_publish = Instant::now();
            }
        };

        let flash_result = firmware::flash_firmware_with_progress(
            &self.uuid,
            self.vid,
            self.pid,
            slot,
            alt,
            data,
            metadata,
            progress_callback,
        )
        .await;

        if let Err(error) = &flash_result
            && error.is_status_refusal()
        {
            tracing::warn!("{what} was refused by update mode: {error}");
            return Ok(Flashed::Refused);
        }
        flash_result.with_context(|| format!("{what} failed"))?;

        if final_progress < total_size {
            eros::bail!(
                "{what} stopped early. Leave it plugged in and try again. ({final_progress} of {total_size} bytes)"
            );
        }
        Ok(Flashed::Written)
    }

    /// Polls until the device stops enumerating as a bootloader. Returns `false` on timeout.
    pub(super) async fn wait_for_bootloader_reset(&self, timeout: Duration) -> bool {
        (|| async {
            ready(!firmware::is_device_in_dfu_mode(
                &self.uuid, self.vid, self.pid,
            ))
        })
        .retry(poll_window(timeout, BOOTLOADER_RESET_POLL_INTERVAL))
        .await
        .is_ok()
    }

    /// Waits for a device that has just reset to come back and puts it in DFU mode,
    /// whichever way it returns: still in the bootloader, or running the
    /// application, which then gets detached again.
    ///
    /// A bootloader that finishes its work (swapping itself in, copying the net core) boots
    /// the application unless something asks for DFU, so the unit has to be taken back in
    /// rather than waited for.
    pub(super) async fn return_to_dfu(&self, timeout: Duration) -> eros::Result<()> {
        let backoff = poll_window(timeout, RETURN_TO_DFU_POLL_INTERVAL);
        tokio::time::sleep(RETURN_TO_DFU_POLL_INTERVAL).await;
        (|| self.enter_dfu())
            .retry(backoff)
            .notify(|e, _| tracing::debug!("Device not back yet: {e}"))
            .await
    }
}
