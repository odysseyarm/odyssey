//! The bootloader step of a DFU update: writing a newer bootloader and checking that it runs.

use std::time::Duration;

use eros::Context as _;
use odyssey_hub_common::config::UpdateImage;
use odyssey_hub_server::firmware;

use super::dfu_session::{DfuSession, Flashed};
use super::downloads::BootloaderImage;
use super::update_state::FirmwareUpdateState;
use super::update_task::{UNCONTROLLED_CONFIRM_RETRY_WAIT, UNCONTROLLED_CONFIRM_WAIT};

/// How long the old bootloader gets to stop enumerating after it was written.
const BOOTLOADER_RESET_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the unit gets to come back, and be taken back into DFU, after the
/// bootloader update.
const BOOTLOADER_RETURN_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a refusing stage2 gets to leave update mode by itself. Stage2 releases that
/// hand an unconfirmed trial back to the application do so within a second.
const REFUSAL_EXIT_TIMEOUT: Duration = Duration::from_secs(5);

impl DfuSession<'_> {
    /// Brings the bootloader to the release the update carries, when it is behind or
    /// the application needs a newer one, and leaves the device in DFU mode.
    ///
    /// This runs before anything else is written. The bootloader performs the
    /// net-core copy and owns the application bank writes, so a fix to either only
    /// helps an update that comes after it. It is also the only window where the
    /// bootloader is the thing enumerating, which is both why its release is
    /// readable and why it can be written at all. Calling it again once the
    /// bootloader is current changes nothing.
    ///
    /// Stage2 refuses the write while stage1 has not confirmed the running stage2. A stage2
    /// that then boots the application gets the trial confirmed (`confirms_trial`) and the
    /// write retried once. Otherwise the result is [`Flashed::Refused`], the unit stays in DFU
    /// mode on the bootloader it has, and the caller carries on without it: the application
    /// it writes confirms the trial. That is an error only when the running bootloader is
    /// below what the application requires.
    ///
    /// With `confirms_trial`, a written stage2 is left running until the application confirms
    /// it. Taking the unit back into DFU before then makes stage1 revert the swap.
    pub(super) async fn ensure_bootloader(
        &self,
        bootloader_image: Option<&BootloaderImage>,
        requires_bootloader: &semver::Version,
        confirms_trial: bool,
    ) -> eros::Result<Flashed> {
        let mut retried = false;
        let mut uncontrolled_wait = UNCONTROLLED_CONFIRM_WAIT;
        loop {
            self.enter_dfu().await?;

            let running =
                firmware::read_bootloader_release_for_device(&self.uuid, self.vid, self.pid)
                    .await
                    .context("Could not read the bootloader release")?;
            let flash_bootloader = firmware::plan_bootloader(
                running.as_ref(),
                bootloader_image.map(|image| &image.version),
                requires_bootloader,
            )?;
            let Some(image) = bootloader_image.filter(|_| flash_bootloader) else {
                tracing::info!("Bootloader {:?} stays as it is", running);
                return Ok(Flashed::Written);
            };

            let alt = firmware::find_bootloader_alt_for_device(&self.uuid, self.vid, self.pid)
                .context("Bootloader cannot be updated over DFU")?;
            tracing::info!(
                "Updating bootloader {:?} -> version {} on alt {}",
                running,
                image.version,
                alt
            );
            let flashed = self
                .flash_staged(
                    "BOOTLOADER",
                    alt,
                    &image.data,
                    &image.metadata,
                    "Update mode installation",
                    |progress, total| FirmwareUpdateState::Flashing { progress, total },
                )
                .await?;
            if flashed == Flashed::Refused {
                if confirms_trial
                    && !retried
                    && self.wait_for_bootloader_reset(REFUSAL_EXIT_TIMEOUT).await
                {
                    tracing::info!("Update mode left to let the application confirm it; retrying");
                    retried = true;
                    self.await_trial_confirmed(uncontrolled_wait).await?;
                    continue;
                }
                // The unit keeps the stage2 it runs, which must still meet the application's floor.
                firmware::plan_bootloader(running.as_ref(), None, requires_bootloader)?;
                return Ok(Flashed::Refused);
            }

            // The write resets the device and the new bootloader boots the
            // application, so the unit comes back running it, not in DFU. Wait
            // out the old bootloader's enumeration first: it would otherwise
            // satisfy the wait below and be read as if it were the new one.
            self.set_state(FirmwareUpdateState::Rebooting);
            if !self
                .wait_for_bootloader_reset(BOOTLOADER_RESET_TIMEOUT)
                .await
            {
                eros::bail!(
                    "It didn't restart after installing the update mode files. Leave it plugged in and try again."
                );
            }
            if confirms_trial {
                self.await_trial_confirmed(uncontrolled_wait).await?;
            }
            self.return_to_dfu(BOOTLOADER_RETURN_TIMEOUT)
                .await
                .context("Device did not return after the bootloader update")?;

            // A completed write and a returning device do not show the new
            // image is the one running. Nothing may go onto a bootloader that
            // never took the update, so read it back.
            let now = firmware::read_bootloader_release_for_device(&self.uuid, self.vid, self.pid)
                .await
                .context("Could not read the bootloader after updating it")?;
            if !firmware::bootloader_took_update(now.as_ref(), &image.version) {
                // Stage1 reverted a trial the application had not confirmed yet. The read-back,
                // not the wait, is what proves the swap, so try once more with longer to confirm.
                if confirms_trial && !retried {
                    tracing::warn!(
                        "Update mode was reverted ({now:?}); retrying with a longer wait"
                    );
                    retried = true;
                    uncontrolled_wait = UNCONTROLLED_CONFIRM_RETRY_WAIT;
                    continue;
                }
                eros::bail!(
                    "Update mode didn't install as expected. Leave it plugged in and try again. (Reported: {now:?}. Expected: {})",
                    image.version
                );
            }
            tracing::info!("Bootloader now reports {:?}", now);
            self.mark_written(UpdateImage::Bootloader);
            return Ok(Flashed::Written);
        }
    }
}
