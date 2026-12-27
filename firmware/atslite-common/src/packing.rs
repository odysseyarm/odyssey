//! Sizes transfers so they fit inside a dongle relay.

use odyssey_protocol::v1::frame::{self, WriteError};
use odyssey_protocol::v1::{MAX_RELAYED_TRANSFER, UnitMsg};

/// Bytes one transfer aims for. A unit behind a dongle has its transfers relayed in one message
/// of the dongle's TX buffer, which bounds them below the BLE SDU. Direct USB transfers use the
/// same target.
pub(crate) const PACKING_TARGET: usize = MAX_RELAYED_TRANSFER;

/// Fills one transfer with `first` and what is queued behind it. Returns the first message that
/// does not fit, which starts the next transfer.
pub(crate) fn pack_queued(
    first: UnitMsg,
    queued: impl FnMut() -> Option<UnitMsg>,
    buf: &mut [u8; PACKING_TARGET],
) -> Result<(usize, Option<UnitMsg>), WriteError> {
    frame::pack_queued(first, queued, buf, PACKING_TARGET)
}
