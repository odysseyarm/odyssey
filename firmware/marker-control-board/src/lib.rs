//! Hardware-free parts of the marker board firmware: owner bond storage, the status LED, the power
//! button and, with the `link` feature, the BLE peripheral.

#![no_std]

mod led;
#[cfg(feature = "link")]
pub mod link;
mod power_button;
pub mod security;

pub use led::Led;
pub use power_button::{ButtonAction, PowerButton};
