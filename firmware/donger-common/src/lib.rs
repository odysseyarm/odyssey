//! Code shared by the firmware of all trackers: COBS framing (`packet`), the state of the USB
//! connection (`usb_connection`), the hosts that said `Hello` (`links`) and the report streams they
//! turned on (`streams`). The `settings` feature adds the store for the settings
//! (`settings_worker`), and the `atslite` feature adds nRF5340 USB device setup with WinUSB support
//! (`usb_device`).

#![cfg_attr(not(test), no_std)]
#![cfg_attr(
    any(feature = "atslite", feature = "settings"),
    expect(
        unsafe_code,
        reason = "the USB serial number comes from a checked ASCII-hex buffer, and the linker script names the flash area for the settings"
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
