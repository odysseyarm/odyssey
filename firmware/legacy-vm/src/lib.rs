#![no_std]

pub mod imu;
pub mod l2cap;
#[macro_use]
pub mod pins;
pub mod platform;
/// nRF52840 hardware setup and task assembly.
pub mod startup;
pub mod utils;

pub use embassy_executor;
pub use embassy_nrf;
pub use legacy_common;
pub use platform::VmPlatform;
