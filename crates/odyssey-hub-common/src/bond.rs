//! The Bluetooth pairings that a tracker keeps.

/// One stored Bluetooth bond of a tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bond {
    /// Identity address of the bonded host, little-endian as on air.
    pub bd_addr: [u8; 6],
    /// That host holds the tracker's Bluetooth link right now.
    pub connected: bool,
    /// The bonded host is this computer's Bluetooth adapter.
    pub this_computer: bool,
}

/// How pairing a tracker with this computer's Bluetooth ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemPairingResult {
    Paired,
    /// Every bond slot of the tracker is in use.
    BondsFull,
    Timeout,
    Cancelled,
}
