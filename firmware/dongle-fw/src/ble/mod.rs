//! BLE central built on trouble-host (pure Rust host) over nrf-sdc.

use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;
use odyssey_protocol::v1::{Channel as UnitChannel, DongleToHost, MAX_RELAYED_TRANSFER};

pub(crate) mod accessories;
pub(crate) mod central;
pub(crate) mod device_task;
pub(crate) mod pairing_scanner;
pub(crate) mod security;
pub(crate) mod task_slots;

pub(crate) use central::{ACTIVE_CONNECTIONS, ActiveConnections, BleManager};

/// One opaque transfer between the host and a unit's L2CAP channel. The dongle never decodes it.
#[derive(Debug)]
pub(crate) struct Transfer {
    pub(crate) unit: [u8; 6],
    pub(crate) channel: UnitChannel,
    pub(crate) bytes: heapless::Vec<u8, MAX_RELAYED_TRANSFER>,
}

impl From<Transfer> for DongleToHost {
    fn from(transfer: Transfer) -> Self {
        Self::Relay {
            unit: transfer.unit,
            channel: transfer.channel,
            bytes: transfer.bytes.into(),
        }
    }
}

/// Transfers from BLE units on their way to USB, one queue per bulk IN endpoint so that reports
/// the host does not read cannot hold back control transfers. Each entry holds a full transfer,
/// so the depths add up to the 16 entries of RAM one shared queue used.
pub(crate) struct DevicePacketChannel {
    pub(crate) control: DevicePacketQueue<4>,
    pub(crate) data: DevicePacketQueue<12>,
}

pub(crate) type DevicePacketQueue<const N: usize> = Channel<ThreadModeRawMutex, Transfer, N>;

impl DevicePacketChannel {
    pub(crate) const fn new() -> Self {
        Self {
            control: Channel::new(),
            data: Channel::new(),
        }
    }
}
// Per-device queues and connection tracking live in `ble::central`.
