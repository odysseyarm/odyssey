//! Numbers that a host, a dongle and a tracker need before they can exchange a message.
//!
//! Released firmware and released hosts use them, so they can't change.
//!
//! Since: Unreleased.

/// L2CAP PSM of a tracker's control channel. 0x0080 and up is the dynamic range of LE PSMs.
///
/// Since: Unreleased.
pub const PSM_CONTROL: u16 = 0x0080;
/// L2CAP PSM of a tracker's data channel.
///
/// Since: Unreleased.
pub const PSM_DATA: u16 = 0x0081;

/// Vendor request on EP0 of a dongle that delivers a transfer.
///
/// Since: Unreleased.
pub const EP0_SEND: u8 = 0x30;
/// Vendor request on EP0 of a dongle that returns the next queued transfer, if any.
///
/// Since: Unreleased.
pub const EP0_RECV: u8 = 0x31;

/// Number of the bulk OUT endpoint of a tracker or dongle.
///
/// Since: Unreleased.
pub const BULK_OUT: u8 = 1;
/// Number of the bulk IN endpoint that carries the control channel.
///
/// Since: Unreleased.
pub const BULK_CONTROL_IN: u8 = 1;
/// Number of the bulk IN endpoint that carries the data channel.
///
/// Since: Unreleased.
pub const BULK_DATA_IN: u8 = 2;
