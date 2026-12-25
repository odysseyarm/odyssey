//! The dongle's rules for its Bluetooth links, as plain state that host tests can drive.
//! `dongle-fw` owns the tasks, the radio and the flash, and asks this crate what to do next.

#![no_std]

mod pairing;

pub use pairing::{Address, Pairing};
