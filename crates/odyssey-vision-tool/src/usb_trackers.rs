//! Finds trackers for the command-line tools.

use eros::{Context as _, Result};
use nusb::DeviceInfo;
use odyssey_usb::device::VmDevice;
use odyssey_usb::find::{self, Kind, UsbDevice};

/// The trackers that are connected by USB and answer. `skipped` is told about each of the others.
///
/// # Errors
///
/// Returns an error if the USB devices cannot be listed.
pub async fn usb_trackers(skipped: impl Fn(String)) -> Result<Vec<DeviceInfo>> {
    let mut devices = find::list().await.context("failed to list USB devices")?;
    devices.retain(|device| device.kind() == Kind::Tracker);

    let mut trackers = Vec::new();
    for info in devices.into_iter().map(UsbDevice::into_info) {
        match VmDevice::probe_usb(&info).await {
            Ok(_) => trackers.push(info),
            Err(error) => skipped(format!(
                "{:04x}:{:04x} - {error}",
                info.vendor_id(),
                info.product_id()
            )),
        }
    }
    Ok(trackers)
}
