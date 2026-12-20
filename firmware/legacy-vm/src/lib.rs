//! Board support for the legacy VM (nRF52840): pin map, BMI270 IMU, a stand-in for the BLE
//! channels it lacks, the `legacy_common` platform, and the startup that runs the firmware.

#![no_std]

pub mod imu;
pub mod l2cap;
#[macro_use]
pub mod pins;
pub mod platform;
pub mod startup;
pub mod utils;

pub use embassy_executor;
pub use embassy_nrf;
pub use legacy_common;
pub use platform::VmPlatform;
