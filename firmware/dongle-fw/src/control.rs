//! EP0 vendor-request path. The host writes framed `HostToDongle` requests with request 0x30 and
//! reads their responses with request 0x31, so requests work while the bulk endpoints are
//! unconfigured. Unsolicited messages go on bulk IN instead.

use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_sync::channel::Channel;
use heapless::Vec;
use odyssey_protocol::v1::{DongleToHost, EP0_TRANSFER};

/// One EP0 payload, decoded later by the task that runs it. `control_out` cannot await.
pub(crate) type Command = Vec<u8, EP0_TRANSFER>;

pub(crate) static COMMANDS: Channel<ThreadModeRawMutex, Command, 4> = Channel::new();
static RESPONSES: Channel<ThreadModeRawMutex, DongleToHost, 4> = Channel::new();

/// Queues the response to an EP0 request for the host's next 0x31 read. Drops it when the queue
/// is full.
pub(crate) fn send_response(response: DongleToHost) {
    if RESPONSES.try_send(response).is_err() {
        defmt::warn!("EP0 response queue full, response dropped");
    }
}

/// Takes the next pending response without blocking, for `control_in`.
pub(crate) fn try_recv_response() -> Option<DongleToHost> {
    RESPONSES.try_receive().ok()
}
