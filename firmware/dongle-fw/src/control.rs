//! EP0 vendor-request path. The host writes framed `HostToDongle` requests with request
//! `EP0_SEND` and reads their responses with request `EP0_RECV`, so requests work while the bulk
//! endpoints are unconfigured. Unsolicited messages go on bulk IN instead.

use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;
use heapless::Vec;
use odyssey_protocol::v1::{DongleToHost, EP0_TRANSFER};

/// One EP0 payload, decoded later by the task that runs it. `control_out` cannot await.
pub(crate) struct Command {
    pub(crate) generation: u32,
    pub(crate) bytes: Vec<u8, EP0_TRANSFER>,
}

/// One request runs at a time, and one that writes flash takes a while. Meanwhile the host may have
/// as many accessory requests waiting as it may send, and some for the dongle itself.
const QUEUE: usize = odyssey_protocol::accessory::MAX_PENDING_REQUESTS + 4;

pub(crate) static COMMANDS: Channel<ThreadModeRawMutex, Command, QUEUE> = Channel::new();
static RESPONSES: Channel<ThreadModeRawMutex, (u32, DongleToHost), QUEUE> = Channel::new();

/// Queues the response to an EP0 request for the host's next `EP0_RECV`. Drops it when the queue
/// is full.
pub(crate) fn send_response(response: DongleToHost, generation: u32) {
    if generation != crate::usb::generation() {
        return;
    }
    if RESPONSES.try_send((generation, response)).is_err() {
        defmt::warn!("EP0 response queue full, response dropped");
    }
}

/// Takes the next pending response without blocking, for `control_in`.
pub(crate) fn try_recv_response() -> Option<DongleToHost> {
    while let Ok((generation, response)) = RESPONSES.try_receive() {
        if generation == crate::usb::generation() {
            return Some(response);
        }
    }
    None
}
