//! Names for what a task serves. All its log lines have them, also those from other
//! crates, so that the log of several devices can be told apart.
//!
//! A task that is started gets its own, or keeps that of its starter with
//! [`tracing::Instrument::in_current_span`]. They are at the error level, so that a filter that
//! only lets errors through keeps them.

use tracing::{Span, error_span};

pub(crate) fn device(uuid: [u8; 6]) -> Span {
    error_span!("device", id = %hex::encode(uuid))
}

pub(crate) fn dongle(id: &str) -> Span {
    error_span!("dongle", id = %id)
}

pub(crate) fn accessory(address: [u8; 6]) -> Span {
    error_span!("accessory", id = %hex::encode(address))
}
