//! The Bluetooth side of the ATS Lite trackers: advertising, pairing, and the channels that carry
//! `v1` messages.
//!
//! What it needs from the board comes in through [`peripheral::Board`], so the same code runs in
//! the pairing simulation (`ble-sim`).

#![cfg_attr(not(test), no_std)]

#[macro_use]
mod fmt;

pub mod l2cap_bridge;
pub mod netcore;
pub mod packing;
pub mod peripheral;
