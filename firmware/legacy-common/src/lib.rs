//! Board-independent firmware for the legacy boards (legacy-atslite and legacy-vm): object mode,
//! image mode, settings, USB and the platform traits each board implements.

#![no_std]
#![expect(
    unsafe_code,
    reason = "Legacy register setup and cfg-noodle callbacks require raw peripheral access"
)]

pub mod platform;

pub mod control;
pub mod fodtrigger;
pub mod image_mode;
pub mod object_mode;
pub mod settings;
pub mod usb;
pub mod utils;

use core::convert::Infallible;

pub use embassy_nrf;
use embassy_nrf::gpio::Output;
use embassy_nrf::mode::Async;
use embassy_nrf::spim::{self, Spim};
pub use embassy_sync;
pub use embassy_time;
use embassy_time::Delay;
pub use embassy_usb;
use embedded_hal_bus::spi::{DeviceError, ExclusiveDevice};
pub use odyssey_protocol;
pub use paj7025;

/// A PAJ7025 on a register SPI bus that borrows its peripheral and pins for `'d`.
pub type Paj<'d> = paj7025::Paj7025<
    ExclusiveDevice<Spim<'d, Async>, Output<'d>, Delay>,
    DeviceError<spim::Error, Infallible>,
>;
