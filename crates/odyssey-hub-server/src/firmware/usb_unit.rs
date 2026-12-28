use std::time::Duration;

use backon::{ConstantBuilder, Retryable as _};
use nusb::MaybeFuture as _;
use odyssey_hub_common::firmware_version::FirmwareVersion;
use odyssey_usb::find::{Kind, UsbDevice, bootloader_id};

use super::dfu_download::{self, Detach};
use super::{
    DfuError, DfuMetadata, DfuReport, NETCORE_ALT_LABEL, determine_target_slot, find_alt_for_slot,
    find_device_by_uuid, find_dfu_interface, read_bootloader_release, read_optional_descriptor,
    shows_dfu_mode, transfer_uses_header,
};

/// A unit that is updated over USB, in its application or its bootloader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsbUnit {
    pub uuid: [u8; 6],
    pub vid: u16,
    /// The product id of its application, also while the bootloader runs under another one.
    pub app_pid: u16,
}

/// The bootloader is not (yet) enumerated in DFU mode.
struct NotInDfuMode;

impl UsbUnit {
    /// Finds the unit under the product id of its application.
    ///
    /// # Errors
    /// Returns [`DfuError`] if it cannot be found by UUID.
    pub fn find_application(&self) -> Result<UsbDevice, DfuError> {
        find_device_by_uuid(&self.uuid, self.vid, self.app_pid)
    }

    /// Finds the unit while it runs its bootloader.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the bootloader cannot be found by UUID.
    pub fn find_bootloader(&self) -> Result<UsbDevice, DfuError> {
        match find_device_by_uuid(&self.uuid, self.vid, bootloader_id(self.app_pid)) {
            Ok(info) => Ok(info),
            // Bootloaders that predate their own product id enumerate under the
            // application's id instead.
            Err(_) => crate::migration::find_bootloader_sharing_app_pid(self),
        }
    }

    /// Opens the unit while it runs its bootloader, and finds its DFU interface.
    fn open_bootloader(&self) -> Result<(nusb::Device, u8), DfuError> {
        let device = self.find_bootloader()?.info().open().wait()?;
        let interface_num = find_dfu_interface(&device)?;
        Ok((device, interface_num))
    }

    /// Whether the unit is connected and running its application. `false` when it is absent,
    /// cannot be opened, or exposes the DFU-mode interface.
    pub fn is_in_app_mode(&self) -> bool {
        self.find_application().is_ok_and(|found| {
            found
                .info()
                .open()
                .wait()
                .is_ok_and(|device| !shows_dfu_mode(&device))
        })
    }

    /// Whether the unit is running its bootloader right now.
    ///
    /// Only DFU-mode interfaces count. Applications expose a runtime DFU interface too.
    pub fn is_in_dfu_mode(&self) -> bool {
        self.find_bootloader()
            .is_ok_and(|found| found.kind() == Kind::Bootloader)
    }

    /// [`determine_target_slot`] for the unit while it runs its bootloader.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the unit cannot be found, opened, or inspected, or does not expose
    /// a suitable application slot.
    pub fn target_slot(&self) -> Result<(&'static str, &'static str, u8), DfuError> {
        let (device, interface_num) = self.open_bootloader()?;
        determine_target_slot(&device, interface_num)
    }

    /// Finds the alt setting that writes the stage2 bootloader itself.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the bootloader cannot be found, opened, or inspected, or does not
    /// expose its bootloader alternate setting.
    pub fn bootloader_alt(&self) -> Result<u8, DfuError> {
        let (device, interface_num) = self.open_bootloader()?;
        find_alt_for_slot(&device, interface_num, "BOOTLOADER")
    }

    /// Finds the alt setting that writes the nRF5340 net core image.
    ///
    /// The stage2 bootloader serves it, so the unit must already be in DFU mode.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the bootloader cannot be found, opened, or inspected, or does not
    /// expose its net-core alternate setting.
    pub fn netcore_alt(&self) -> Result<u8, DfuError> {
        let (device, interface_num) = self.open_bootloader()?;
        find_alt_for_slot(&device, interface_num, NETCORE_ALT_LABEL)
    }

    /// Reads the bootloader's `SemVer`, preferring the counter identity over the historical
    /// descriptor-4 Cargo versions. The unversioned USB default `0x0010` yields `None`.
    ///
    /// # Errors
    /// Returns [`DfuError`] when the unit is missing, reports unknown legacy counter, or lacks a
    /// readable modern `SemVer`.
    pub async fn bootloader_release(&self) -> Result<Option<semver::Version>, DfuError> {
        read_bootloader_release(self.find_bootloader()?.info()).await
    }

    /// Reads what the stage2 bootloader reports in DFU mode.
    ///
    /// # Errors
    /// Returns [`DfuError`] when the unit is missing or its bootloader version cannot be read.
    /// Descriptors that stage2 does not serve read as unknown instead.
    pub async fn dfu_report(&self) -> Result<DfuReport, DfuError> {
        use odyssey_protocol::bootloader_diagnostics::{DFU_REASON_INDEX, NETCORE_VERSION_INDEX};

        let found = self.find_bootloader()?;
        let info = found.info();
        let bootloader = read_bootloader_release(info).await?;
        let bcd_device = info.device_version();
        // Counter-identified and unversioned bootloaders predate the diagnostic descriptors.
        if bcd_device & 0xF000 == 0xF000 || bcd_device == 0x0010 {
            return Ok(DfuReport {
                bootloader,
                ..DfuReport::default()
            });
        }
        let device = info.open().await?;
        let netcore = read_optional_descriptor(&device, NETCORE_VERSION_INDEX)
            .await
            .and_then(|text| text.parse::<FirmwareVersion>().ok())
            .unwrap_or_default();
        let reason = read_optional_descriptor(&device, DFU_REASON_INDEX).await;
        Ok(DfuReport {
            bootloader,
            netcore,
            reason,
        })
    }

    /// Sends DFU detach to the unit while it runs its application. It resets and re-enumerates in
    /// its bootloader.
    ///
    /// An immediate reset can interrupt the control transfer. Transfer errors count as success
    /// only when the unit enumerates its DFU-mode interface within 10 s.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the unit cannot be found, opened, or claimed, if its DFU interface
    /// cannot be opened, or if detach fails without subsequent DFU-mode enumeration.
    pub async fn detach(&self) -> Result<(), DfuError> {
        let device = self.find_application()?.info().open().wait()?;

        let interface_num = find_dfu_interface(&device)?;
        let interface = device.claim_interface(interface_num).wait()?;

        match dfu_download::detach(device, interface).await? {
            Detach::Acknowledged => Ok(()),
            Detach::Interrupted(error) => self
                .wait_for_dfu_mode(Duration::from_secs(10))
                .await
                .map_err(|_absent| error.into()),
        }
    }

    /// Polls every 100 ms until the unit shows its DFU-mode interface (protocol 0x02, not the
    /// application's runtime 0x01).
    ///
    /// # Errors
    /// Returns [`DfuError::DeviceNotFound`] once `timeout` has passed without the unit exposing
    /// its DFU-mode interface.
    pub async fn wait_for_dfu_mode(&self, timeout: Duration) -> Result<(), DfuError> {
        tracing::debug!("Waiting for the DFU mode of {self:02x?}");

        let poll = (|| async {
            // The bootloader is listed before it can be opened, and the caller goes on to open it.
            match self.open_bootloader() {
                Ok((device, _)) if shows_dfu_mode(&device) => Ok(()),
                _ => Err(NotInDfuMode),
            }
        })
        .retry(
            ConstantBuilder::default()
                .with_delay(Duration::from_millis(100))
                .without_max_times(),
        );
        if let Ok(Ok(())) = tokio::time::timeout(timeout, poll).await {
            Ok(())
        } else {
            tracing::debug!("No DFU mode after {timeout:?}");
            Err(DfuError::DeviceNotFound)
        }
    }

    /// Flashes `firmware` into `slot`.
    ///
    /// The unit must already be in its bootloader. `slot` is `APP_A` or `APP_B`, written through
    /// alt setting `alt`. Progress is logged every 10%, and `progress` gets the written and total
    /// bytes of the image. `metadata.component` must match the image's role, and the bootloader's
    /// format generation must match the release's floor.
    ///
    /// # Errors
    /// Returns [`DfuError`] if the bootloader cannot be found, opened, or claimed, or if the DFU
    /// transfer fails.
    pub async fn flash<F>(
        &self,
        slot: &str,
        alt: u8,
        firmware: &[u8],
        metadata: &DfuMetadata,
        progress: F,
    ) -> Result<(), DfuError>
    where
        F: FnMut(usize, usize) + Unpin,
    {
        let version = self.bootloader_release().await?;
        let use_metadata = transfer_uses_header(metadata, version.as_ref())?;
        let (device, interface_num) = self.open_bootloader()?;
        let interface = device.claim_interface(interface_num).wait()?;
        let dfu = dfu_download::open(device, interface, alt).await?;
        tracing::info!("Flashing {} bytes to slot {slot}", firmware.len());
        let component = use_metadata.then_some(metadata.component);
        dfu_download::download_image(dfu, component, firmware, progress).await
    }
}
