//! USB enumeration shared by the `mux`, `device` and `bond` commands.

use eros::Context as _;
use nusb::{DeviceInfo, MaybeFuture as _};
use odyssey_protocol::USB_VENDOR_ID;
use odyssey_usb::find::{self, Kind, UsbDevice};

fn list(kind: Kind) -> eros::Result<Vec<UsbDevice>> {
    let mut devices = find::list().wait().context("Failed to list USB devices")?;
    devices.retain(|device| device.kind() == kind);
    Ok(devices)
}

pub(crate) fn list_muxes() -> eros::Result<Vec<UsbDevice>> {
    list(Kind::Dongle)
}

/// Every direct (lite/vm) device, whatever transport mode it is in.
pub(crate) fn list_vm_usb_devices() -> eros::Result<Vec<UsbDevice>> {
    list(Kind::Tracker)
}

/// Every device with our vendor id, which also belongs to boards that aren't ours.
pub(crate) fn list_nordic_devices() -> eros::Result<Vec<DeviceInfo>> {
    Ok(nusb::list_devices()
        .wait()
        .context("Failed to list USB devices")?
        .filter(|info| info.vendor_id() == USB_VENDOR_ID)
        .collect())
}

pub(crate) fn product_name(info: &DeviceInfo) -> &str {
    info.product_string().unwrap_or("Unknown")
}

pub(crate) fn format_bd_addr(addr: [u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        addr[0], addr[1], addr[2], addr[3], addr[4], addr[5]
    )
}
