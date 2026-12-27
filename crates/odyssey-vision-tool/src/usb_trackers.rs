//! Finds trackers for the command-line tools.

use eros::{Context as _, Result};
use nusb::DeviceInfo;
use odyssey_protocol::v1::TransportMode;
use odyssey_protocol::{ProductId, USB_VENDOR_ID};
use odyssey_usb::device::VmDevice;

/// The trackers that are connected by USB and set to use it. `skipped` is told about each of the
/// others.
///
/// # Errors
///
/// Returns an error if the USB devices cannot be listed.
pub async fn usb_trackers(skipped: impl Fn(String)) -> Result<Vec<DeviceInfo>> {
    let devices = nusb::list_devices()
        .await
        .context("failed to list USB devices")?;

    let mut trackers = Vec::new();
    for info in devices {
        if info.vendor_id() != USB_VENDOR_ID
            || !ProductId::from_u16(info.product_id()).is_some_and(ProductId::is_tracker)
        {
            continue;
        }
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
