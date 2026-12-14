use crate::{List, ota};

/// Largest OTA image chunk that fits in a relayed control request while keeping flash alignment.
pub const MAX_OTA_DATA: usize = 220;

/// Largest OTA frame that fits in the tracker control transport.
pub const MAX_OTA_FRAME: usize = MAX_OTA_DATA + ota::DATA_HEADER_LEN;

/// A shared OTA request frame carried by tracker control.
pub type OtaRequest = List<u8, MAX_OTA_FRAME>;

/// A shared OTA status frame carried by tracker control.
pub type OtaStatus = [u8; ota::STATUS_LEN];
