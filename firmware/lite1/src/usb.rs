//! USB identifiers for lite1. `donger_common::usb_device` builds the USB device, with
//! vendor-specific bulk endpoints.

pub const PID: u16 = odyssey_protocol::ProductId::AtsPro as u16;
pub const DEVICE_INTERFACE_GUID: &str = "{A4769731-EC56-49FF-9924-613E5B3D4D6C}";
