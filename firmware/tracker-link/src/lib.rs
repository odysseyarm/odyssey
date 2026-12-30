//! The Bluetooth side of the ATS Lite trackers: advertising, pairing, and the channels that carry
//! `v1` messages. It also says whether a tracker that starts stays off, and when
//! one that nobody uses may turn off.
//!
//! What it needs from the board comes in through [`peripheral::Board`], so the same code runs in
//! the pairing simulation (`ble-sim`).

#![cfg_attr(not(test), no_std)]

#[macro_use]
mod fmt;

pub mod image_mode;
pub mod l2cap_bridge;
pub mod netcore;
pub mod packing;
pub mod pairing;
pub mod peripheral;
pub mod start;
pub mod unused;
