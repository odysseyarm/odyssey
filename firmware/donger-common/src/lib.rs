//! Code shared by the firmware of all trackers: COBS framing (`packet`), the state of the USB
//! connection (`usb_connection`), the hosts that said `Hello` (`links`) and the report streams they
//! turned on (`streams`). The `settings` feature adds the store for the settings
//! (`settings_worker`), and the `atslite` feature adds nRF5340 USB device setup with WinUSB support
//! (`usb_device`).

#![cfg_attr(not(test), no_std)]
#![cfg_attr(
    feature = "settings",
    expect(
        unsafe_code,
        reason = "the linker script names the flash area for the settings"
    )
)]

pub mod links;
pub mod packet;
pub mod streams;
pub mod usb_connection;

#[cfg(feature = "atslite")]
pub mod usb_device;

#[cfg(feature = "settings")]
pub mod settings_worker;

/// Writes the USB serial number of a tracker, which has the first six bytes of its chip's id, to
/// `buf`. The bootloaders of the ATS Lites show the same one.
pub fn serial_number(device_id: [u8; 8], buf: &mut [u8; 12]) -> &str {
    let [a, b, c, d, e, f, ..] = device_id;
    better_dfu::serial_number([a, b, c, d, e, f], better_dfu::Digits::Lowercase, buf)
}

/// Expands to a zeroed `&'static mut [u8; $size]` backed by a `ConstStaticCell`.
/// Each expansion site owns one buffer and panics if evaluated a second time.
#[macro_export]
macro_rules! static_byte_buffer {
    ($size:expr_2021) => {{
        static BUFFER: static_cell::ConstStaticCell<[u8; $size]> =
            static_cell::ConstStaticCell::new([0u8; $size]);
        BUFFER.take()
    }};
}
