//! Transfer and message size limits. A transfer is one USB bulk transfer, one BLE SDU, one EP0
//! vendor-request payload or one relayed buffer.

/// BLE L2CAP SDU. The unit closes the channel on anything larger, whatever MTU it announces.
///
/// Since: Unreleased.
pub const BLE_SDU: usize = 251;
/// EP0 vendor-request payload.
///
/// Since: Unreleased.
pub const EP0_TRANSFER: usize = 256;
/// Largest transfer a unit accepts on its USB bulk endpoint.
///
/// Since: Unreleased.
pub const UNIT_USB_RX: usize = 512;
/// Largest transfer the dongle accepts from the host.
///
/// Since: Unreleased.
pub const DONGLE_RX: usize = 512;
/// Largest transfer the dongle sends to the host.
///
/// Since: Unreleased.
pub const DONGLE_TX: usize = 256;
/// Largest single encoded message. The reader decodes inside a zeroed buffer of this size.
///
/// Since: Unreleased.
pub const MAX_MESSAGE: usize = 256;
/// Largest framed transfer holding one [`super::Hello`].
///
/// Every field is at its widest and the firmware version string is 80 bytes. Sized for buffers
/// that store a ready-made Hello, such as the marker board's Hello characteristic.
///
/// Since: Unreleased.
pub const MAX_HELLO_TRANSFER: usize = 160;

/// Bytes of a `Relay` transfer besides its payload: the transfer's length prefix (2), the
/// message tag (1), the unit address with its length byte (7), the channel (1) and the payload
/// length (2).
const RELAY_OVERHEAD: usize = 13;

/// Largest unit transfer the dongle can relay to the host in one `Relay` message.
///
/// A unit that may sit behind a dongle packs its reports and sizes its OTA chunks to this
/// limit, not to the BLE SDU.
///
/// Since: Unreleased.
pub const MAX_RELAYED_TRANSFER: usize = DONGLE_TX - RELAY_OVERHEAD;

const _: () = assert!(MAX_RELAYED_TRANSFER <= BLE_SDU);
const _: () = assert!(MAX_RELAYED_TRANSFER + RELAY_OVERHEAD - 2 <= MAX_MESSAGE);
