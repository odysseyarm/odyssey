//! Tracker bonds: the queue of commands for the task that owns the stored ones, and removal from
//! the host stack.

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use odyssey_protocol::v1::MAX_DEVICES;
use trouble_host::Stack;
use trouble_host::prelude::BdAddr;

use super::central::Uuid;
use crate::storage::{BondData, Settings};

/// Commands for the single task that owns bond persistence. Clearing through
/// the same queue prevents an in-flight store from resurrecting a cleared bond.
pub(crate) enum BondCommand {
    /// The link to `tracker` is encrypted. `bond` is its new key, unless a stored one still fits.
    Secured {
        tracker: Uuid,
        bond: Option<BondData>,
    },
    Clear,
}

/// One slot per device task, so simultaneous pairing completions all survive.
pub(crate) static BOND_COMMANDS: Channel<CriticalSectionRawMutex, BondCommand, MAX_DEVICES> =
    Channel::new();

/// Makes the host stack forget every tracker, also one that was paired just now and isn't stored
/// yet. The stored accessories stay.
pub(crate) async fn forget_trackers(
    stack: &Stack<'static, crate::Controller, crate::Pool>,
    settings: &Settings,
) {
    let mut purged = 0_u32;
    while let Some(identity) =
        stack.with_bond_information(|bonds| bonds.first().map(|bond| bond.identity))
    {
        if stack.remove_bond_information(identity).is_err() {
            break;
        }
        purged += 1;
    }
    defmt::info!("Removed {} bond(s) from the host stack", purged);
    for bond in settings.get_accessory_bonds().await.slots.iter().flatten() {
        let _ = stack.add_bond_information(marker_link::bond_information(bond));
    }
}

/// Makes the host stack forget every bond with `address`.
pub(crate) fn forget(stack: &Stack<'static, crate::Controller, crate::Pool>, address: BdAddr) {
    while let Some(identity) = stack.with_bond_information(|bonds| {
        bonds
            .iter()
            .find(|bond| bond.identity.addr.addr == address)
            .map(|bond| bond.identity)
    }) {
        if stack.remove_bond_information(identity).is_err() {
            break;
        }
    }
}
