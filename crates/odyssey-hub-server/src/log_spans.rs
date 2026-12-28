//! Names for what a task serves. All its log lines have them, also those from other
//! crates, so that the log of several devices can be told apart.
//!
//! A task that is started gets its own, or keeps that of its starter with
//! [`tracing::Instrument::in_current_span`]. They are at the error level, so that a filter that
//! only lets errors through keeps them.

use tracing::{Span, error_span};

/// For what serves a unit. It outlives the link that it was started with, so it doesn't have the
/// name of a dongle.
pub(crate) fn device(uuid: [u8; 6]) -> Span {
    error_span!(parent: None, "device", id = %hex::encode(uuid))
}

/// For one link to a unit, within the name of the dongle that has it.
pub(crate) fn link(uuid: [u8; 6]) -> Span {
    error_span!("device", id = %hex::encode(uuid))
}

pub(crate) fn dongle(id: &str) -> Span {
    error_span!("dongle", id = %id)
}

pub(crate) fn accessory(address: [u8; 6]) -> Span {
    error_span!("accessory", id = %hex::encode(address))
}
