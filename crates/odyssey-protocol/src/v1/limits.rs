//! Transfer and message size limits. A transfer is one USB bulk transfer, one BLE SDU, one EP0
//! vendor-request payload or one relayed buffer.

/// Largest BLE L2CAP SDU. The unit closes the channel if it receives anything larger, whatever
/// MTU it announces.
///
/// Since: Unreleased.
pub const BLE_SDU: usize = 251;
/// Largest EP0 vendor-request payload.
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
/// Largest transfer the dongle sends to the host: one relayed control transfer.
///
/// Since: Unreleased.
pub const DONGLE_TX: usize = MAX_RELAYED_TRANSFER + RELAY_OVERHEAD;
/// Largest single encoded message.
///
/// Since: Unreleased.
pub const MAX_MESSAGE: usize = 264;
/// Largest framed transfer holding one [`super::Hello`].
///
/// This assumes every field is at its widest, each version is a 32-byte Nightly, and the
/// extension area is full. Use it to size buffers that store a ready-made Hello, such as the
/// marker board's Hello characteristic. A tracker behind a dongle sends its Hello in one relayed
/// transfer.
///
/// Since: Unreleased.
pub const MAX_HELLO_TRANSFER: usize = 178;

/// Bytes of a control `Relay` transfer besides its payload: the transfer's length prefix (2),
/// the postcard-rpc header (6), the unit address with its length byte (7), the channel (1)
/// and the payload length (2). A data `Relay` has no header and is 6 bytes shorter.
const RELAY_OVERHEAD: usize = 18;

/// Largest unit transfer the dongle can relay to the host in one `Relay` message.
///
/// A unit that may sit behind a dongle packs its reports and sizes its OTA chunks to this
/// limit, not to the BLE SDU.
///
/// Since: Unreleased.
pub const MAX_RELAYED_TRANSFER: usize = 243;

const _: () = assert!(MAX_RELAYED_TRANSFER <= BLE_SDU);
const _: () = assert!(DONGLE_TX - 2 <= MAX_MESSAGE);
const _: () = assert!(MAX_HELLO_TRANSFER <= MAX_RELAYED_TRANSFER);
