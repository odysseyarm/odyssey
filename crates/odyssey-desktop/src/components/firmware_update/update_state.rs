//! The states of a firmware update, from the availability check to the result, and their
//! wording.

use super::update_notes::{HeldBack, NetCoreBlocked};

#[derive(Clone, Debug, PartialEq)]
pub(super) enum FirmwareUpdateState {
    /// No update available, or not checked yet.
    Idle,
    /// An update is available but the device has no USB control connection.
    NeedsUsbConnection {
        current: [u32; 3],
        available: String,
    },
    Available {
        current: [u32; 3],
        available: String,
        device_type: String,
        vid: u16,
        pid: u16,
        held_back: Option<HeldBack>,
        net_core_blocked: Option<NetCoreBlocked>,
        format_blocked: Option<String>,
    },
    /// The unit sits in its stage2 bootloader instead of running its application. Recovery
    /// installs the bundled release over USB.
    Recover {
        current: [u32; 3],
        available: String,
        device_type: String,
        vid: u16,
        pid: u16,
    },
    /// A newer firmware exists but this desktop is too old to install any of it.
    NeedsNewerDesktop(HeldBack),
    /// A newer firmware exists but the unit's net core is too old to take any of it.
    NetCoreBlockedNoPath(NetCoreBlocked),
    BootloaderUnknown,
    /// The installed ATS Lite bootloader uses an incompatible image format.
    IncompatibleBootloader,
    Downloading,
    /// The DFU detach request is being sent.
    Detaching,
    WaitingForDfu,
    WaitingForDongleButton,
    InstallingDongleBootloader,
    /// Writing the application image.
    Flashing {
        progress: usize,
        total: usize,
    },
    /// Writing the net core (BLE controller) image.
    FlashingNetCore {
        progress: usize,
        total: usize,
    },
    /// Waiting for the net core to report the release that was just written.
    VerifyingNetCore,
    /// Waiting for the net core bootloader to copy the staged net core image and
    /// the device to return to DFU mode.
    InstallingNetCore,
    /// The application runs, and the net core that update mode refused goes over OTA.
    FinishingNetCore,
    /// Waiting for the device to reboot after flashing.
    Rebooting,
    /// Reading back the firmware version the device came back with.
    Verifying,
    /// The device came back running the expected version.
    Complete,
    Failed(String),
    DongleSetupRequired,
}

pub(super) const BYTES_PER_KB: usize = 1024;

/// Explains [`FirmwareUpdateState::IncompatibleBootloader`], shown under its title.
pub(super) const FACTORY_UPDATE_BODY: &str = "Newer firmware for this tracker can't be installed from the Odyssey app. The tracker keeps working with the firmware it has. Contact Odyssey support to get the factory update.";

/// Whole percent of `total` that `progress` covers. An empty image counts as 0.
pub(super) fn percent_complete(progress: usize, total: usize) -> usize {
    (progress * 100).checked_div(total).unwrap_or(0)
}

impl FirmwareUpdateState {
    /// Whether this is a state from before an update starts.
    ///
    /// The availability check owns those states. The update itself owns every later state,
    /// including its final result.
    pub(super) fn is_before_update(&self) -> bool {
        matches!(
            self,
            Self::Idle
                | Self::Available { .. }
                | Self::NeedsUsbConnection { .. }
                | Self::NeedsNewerDesktop(_)
                | Self::NetCoreBlockedNoPath(_)
                | Self::BootloaderUnknown
                | Self::Recover { .. }
                | Self::IncompatibleBootloader
        )
    }

    /// Bytes written and total bytes of an image being flashed.
    pub(super) fn flash_progress(&self) -> Option<(usize, usize)> {
        match self {
            Self::Flashing { progress, total } | Self::FlashingNetCore { progress, total } => {
                Some((*progress, *total))
            }
            _ => None,
        }
    }

    /// The fixed wording of the state, shared by every place that shows one.
    /// States that carry data show it next to this text.
    pub(super) fn status_text(&self) -> &'static str {
        match self {
            Self::Idle => "No update shown",
            Self::NeedsUsbConnection { .. } => {
                "To update, connect it to this computer using the USB cable."
            }
            Self::NeedsNewerDesktop(_) => "Update the Odyssey app",
            Self::NetCoreBlockedNoPath(_) => "No compatible update. Contact Odyssey support.",
            Self::BootloaderUnknown => "Checking for updates…",
            Self::IncompatibleBootloader => "Needs a factory update",
            Self::Available { .. } => "Update available",
            Self::Recover { .. } => "In update mode",
            Self::Downloading => "Getting the update… Leave the USB cable or dongle plugged in.",
            Self::Detaching => "Preparing to update… Leave it plugged in.",
            Self::WaitingForDfu => "Starting update mode… Leave it plugged in.",
            Self::WaitingForDongleButton => {
                "For a Laird dongle, leave it plugged in and press and release its pinhole button. For a Fanstel dongle, unplug it, then press and hold its Bootloader button while you plug it back into the same USB port. Keep holding it for 2 seconds, then release it and leave the dongle plugged in."
            }
            Self::InstallingDongleBootloader => {
                "Setting up update mode… Leave the dongle plugged in."
            }
            Self::Flashing { .. } => "Installing firmware…",
            Self::FlashingNetCore { .. } => "Sending Bluetooth firmware…",
            Self::VerifyingNetCore => "Checking Bluetooth firmware… Leave it plugged in.",
            Self::InstallingNetCore => "Installing Bluetooth firmware… Leave it plugged in.",
            Self::FinishingNetCore => {
                "Finishing the update… The tracker restarts again to install its Bluetooth firmware. Leave it plugged in."
            }
            Self::Rebooting => "Waiting for the device to restart… Leave it plugged in.",
            Self::Verifying => "Checking the update… Leave it plugged in.",
            Self::Complete => "Update complete",
            Self::Failed(_) => "Update failed",
            Self::DongleSetupRequired => {
                "For a Laird dongle, leave it plugged in and press and release its pinhole button. For a Fanstel dongle, unplug it, then press and hold its Bootloader button while you plug it back into the same USB port. Keep holding it for 2 seconds, then release it. Leave the dongle plugged in and select Set up dongle."
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_empty_and_partial_images() {
        assert_eq!(percent_complete(0, 0), 0);
        assert_eq!(percent_complete(512, 2048), 25);
        assert_eq!(percent_complete(2048, 2048), 100);
    }

    #[test]
    fn only_flashing_states_report_progress() {
        let flashing = FirmwareUpdateState::Flashing {
            progress: 3,
            total: 9,
        };
        assert_eq!(flashing.flash_progress(), Some((3, 9)));
        assert_eq!(FirmwareUpdateState::Rebooting.flash_progress(), None);
    }

    #[test]
    fn a_running_update_is_not_before_update() {
        assert!(FirmwareUpdateState::Idle.is_before_update());
        assert!(!FirmwareUpdateState::Downloading.is_before_update());
        assert!(!FirmwareUpdateState::Failed("x".into()).is_before_update());
    }
}
