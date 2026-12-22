//! Tracker bond persistence: the queue of bond commands for the task that owns the stored bonds.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use odyssey_protocol::v1::MAX_DEVICES;

use crate::storage::BondData;

/// Commands for the single task that owns bond persistence. Clearing through
/// the same queue prevents an in-flight store from resurrecting a cleared bond.
pub(crate) enum BondCommand {
    Store(BondData),
    Clear,
}

/// One slot per device task, so simultaneous pairing completions all survive.
pub(crate) static BOND_COMMANDS: Channel<CriticalSectionRawMutex, BondCommand, MAX_DEVICES> =
    Channel::new();
