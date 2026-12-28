//! Finds trackers for the command-line tools.

use eros::{Context as _, Result};
use nusb::DeviceInfo;
use odyssey_protocol::v1::TransportMode;
use odyssey_usb::device::VmDevice;
use odyssey_usb::find::{self, Kind, UsbDevice};

/// The trackers that are connected by USB and set to use it. `skipped` is told about each of the
/// others.
///
/// # Errors
///
/// Returns an error if the USB devices cannot be listed.
pub async fn usb_trackers(skipped: impl Fn(String)) -> Result<Vec<DeviceInfo>> {
    let mut devices = find::list().await.context("failed to list USB devices")?;
    devices.retain(|device| device.kind() == Kind::Tracker);

    let mut trackers = Vec::new();
    for info in devices.into_iter().map(UsbDevice::into_info) {
        let reason = match VmDevice::probe_transport_mode(&info).await {
            Ok(TransportMode::Usb) => {
                trackers.push(info);
                continue;
            }
            Ok(mode) => format!("transport mode {mode:?}"),
            Err(error) => format!("failed to probe mode: {error}"),
        };
        skipped(format!(
            "{:04x}:{:04x} - {reason}",
            info.vendor_id(),
            info.product_id()
        ));
    }
    Ok(trackers)
}
