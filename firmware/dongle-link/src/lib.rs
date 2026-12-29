//! The dongle's rules for its Bluetooth links, as plain state that host tests can drive.
//! `dongle-fw` owns the tasks, the radio and the flash, and asks this crate what to do next.

#![no_std]

#[cfg(test)]
extern crate std;

mod accessories;
pub mod advertisement;
pub mod airtime;
pub mod bonds;
mod names;
mod pairing;
mod radio;
mod unread;

pub use accessories::{Accessories, Ticket};
pub use names::{Name, Names};
pub use pairing::{Address, Pairing};
pub use radio::{Due, Radio, Turn};
pub use unread::{UNREAD_LIMIT, Unread};
