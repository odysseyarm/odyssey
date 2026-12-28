//! How the dongle divides the time of its one radio between its links.
//!
//! Each link gets a turn once per interval. With the short interval, the turns of the tracker
//! alone fill the radio's time, so an accessory that is due takes the place of one of them: the
//! controller prefers the link that asked for the time first, and an accessory asks 30 ms ahead.
//! Whatever a turn does not need goes to the background scan. It then comes in shorter pieces, so
//! the scan needs more advertisements to notice a device.
//!
//! Every time here is in microseconds. The clock of the dongle has ticks of 30.5 us, so a
//! `Duration` would not hold them exactly.

use odyssey_protocol::accessory::ACCESSORY_CAPACITY;

/// How often the dongle and its tracker talk at first, and for good if one of the two does not
/// support [`TRACKER_INTERVAL`]. Bluetooth starts no link with a shorter one.
pub const FIRST_INTERVAL: u32 = 7_500;

/// How often the dongle and its tracker talk once both have agreed to it.
pub const TRACKER_INTERVAL: u32 = 2_500;

/// How often the dongle and an accessory talk. A multiple of both intervals of the tracker, so
/// their turns keep their distance instead of drifting into each other.
pub const ACCESSORY_INTERVAL: u32 = 30_000;

/// The time that each link gets for certain when it is due.
pub const TURN: u32 = 2_500;

/// The longest link-layer payload in bytes.
pub const LINK_PAYLOAD: u16 = 251;

/// The time that a packet with [`LINK_PAYLOAD`] takes on the 2M PHY.
///
/// Neither side may ask for more. A controller keeps the time that the other side asked for free
/// in every interval, and with the 2,120 us of the 1M PHY too little of the short one is left for
/// its own long packets.
pub const LINK_PAYLOAD_MICROS: u16 = 1_064;

/// The pause after each packet.
const GAP: u32 = 150;

/// The camera frames of the fastest tracker in a second. Each one takes one packet.
const FRAMES: usize = 180;

const fn turns_a_second(interval: u32) -> usize {
    1_000_000_u32.div_ceil(interval) as usize
}

// A turn has room for one long packet from each side.
const _: () = assert!(TURN >= 2 * (LINK_PAYLOAD_MICROS as u32 + GAP));
// The controller starts turns a multiple of `TURN` apart. So an accessory takes the place of one
// turn of the tracker, and not of parts of two.
const _: () = assert!(TURN == TRACKER_INTERVAL);
// With every accessory connected, enough turns are left to send each second frame twice.
const _: () = assert!(
    turns_a_second(TRACKER_INTERVAL)
        >= ACCESSORY_CAPACITY * turns_a_second(ACCESSORY_INTERVAL) + FRAMES * 3 / 2
);
// With the first interval, the tracker and two accessories get their turns side by side.
const _: () = assert!(3 * TURN <= FIRST_INTERVAL);
const _: () = assert!(ACCESSORY_INTERVAL.is_multiple_of(TRACKER_INTERVAL));
const _: () = assert!(ACCESSORY_INTERVAL.is_multiple_of(FIRST_INTERVAL));
