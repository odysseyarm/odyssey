//! BLE central built on trouble-host (pure Rust host) over nrf-sdc.

use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;

pub(crate) mod accessories;
pub(crate) mod central;
pub(crate) mod device_task;
pub(crate) mod pairing_scanner;
pub(crate) mod security;
pub(crate) mod task_slots;

pub(crate) use central::{ACTIVE_CONNECTIONS, ActiveConnections, BleManager};

/// Packets from BLE devices on their way to USB. Depth 32 rather than 64 to
/// save RAM.
pub(crate) type DevicePacketChannel =
    Channel<ThreadModeRawMutex, odyssey_protocol::mux::DevicePacket, 32>;
// Per-device queues and connection tracking live in `ble::central`.
