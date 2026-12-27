//! Code shared by the firmware for the tracker boards with PAG766x sensors: COBS framing
//! (`packet`), with the `atslite` feature, nRF5340 USB device setup with WinUSB support
//! (`usb_device`), and with the `settings` feature, the task that keeps settings in flash
//! (`settings_worker`).

#![no_std]
#![cfg_attr(
    feature = "atslite",
    expect(
        unsafe_code,
        reason = "USB serial descriptor conversion uses a checked ASCII-hex buffer"
    )
)]

pub mod packet;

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
