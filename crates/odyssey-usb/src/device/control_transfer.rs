//! Vendor control transfers on EP0 (interface recipient), the dongle's request side channel
//! next to its bulk endpoints.
//!
//! EP0 is request/reply only: a transfer is pushed with a vendor [`EP0_SEND`] request and its response
//! is read with a vendor [`EP0_RECV`] request. Nothing unsolicited ever arrives here; events come on
//! bulk IN. One task owns the endpoint: control transfers share one pipe, so a poll that is
//! waiting would hold up a send. The task therefore polls only while [`Interest`] says a request
//! awaits its response, in short slices, and sends between slices.

use std::sync::Arc;
use std::time::{Duration, Instant};

use nusb::Interface;
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient, TransferError};
use odyssey_protocol::link::{EP0_RECV, EP0_SEND};
use odyssey_protocol::v1::Channel;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument as _, debug, error};

use super::transport::{Incoming, Interest};

/// A device that cannot take a transfer within this has stalled.
const SEND_TIMEOUT: Duration = Duration::from_millis(1000);
/// How long a dongle may refuse a transfer because its queue is full. It answers its requests one
/// by one, and some of them write flash.
const BUSY_TIMEOUT: Duration = REQUEST_TIMEOUT;
/// Pause before a refused transfer is sent again.
const BUSY_BACKOFF: Duration = Duration::from_millis(20);
/// Length of one poll. A send waits at most this long behind a poll that found nothing.
const POLL_SLICE: Duration = Duration::from_millis(100);
/// Pause after a poll answered with no data, so a device that answers an empty queue at once
/// is not polled at bus speed.
const EMPTY_POLL_BACKOFF: Duration = Duration::from_millis(2);

/// Largest transfer the host asks for in one poll.
pub(super) const RECV_BUFFER_LENGTH: u16 = odyssey_protocol::v1::EP0_TRANSFER as u16;

/// How long to wait for the reply to a request. Long enough for a flash write.
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for the reply to a request that a device answers at once.
pub(super) const QUICK_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs the EP0 task of one interface. Ends, and cancels `cancel`, when the endpoint fails, the
/// receiver of `incoming` is gone or `cancel` fires.
pub(super) fn spawn_ep0(
    iface: Interface,
    mut outgoing: mpsc::Receiver<Vec<u8>>,
    incoming: mpsc::Sender<Incoming>,
    interest: Arc<Interest>,
    cancel: CancellationToken,
) {
    tokio::spawn(
        async move {
            let index = u16::from(iface.interface_number());
            loop {
                let result = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    () = incoming.closed() => break,
                    result = step(&iface, index, &mut outgoing, &incoming, &interest) => result,
                };
                match result {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        error!("ep0 transfer failed: {e}");
                        break;
                    }
                }
            }
            cancel.cancel();
            debug!("ep0 task exits");
        }
        .in_current_span(),
    );
}

/// Sends one queued transfer, or polls for a while if someone waits, or sleeps until either
/// happens. Returns false when the writer side is gone.
async fn step(
    iface: &Interface,
    index: u16,
    outgoing: &mut mpsc::Receiver<Vec<u8>>,
    incoming: &mpsc::Sender<Incoming>,
    interest: &Interest,
) -> Result<bool, TransferError> {
    match outgoing.try_recv() {
        Ok(transfer) => {
            send(iface, index, &transfer).await?;
            return Ok(true);
        }
        Err(mpsc::error::TryRecvError::Disconnected) => return Ok(false),
        Err(mpsc::error::TryRecvError::Empty) => {}
    }
    if interest.active() {
        let Some(transfer) = poll(iface, index).await? else {
            return Ok(true);
        };
        return Ok(incoming.send((Channel::Control, transfer)).await.is_ok());
    }
    tokio::select! {
        biased;
        transfer = outgoing.recv() => match transfer {
            Some(transfer) => send(iface, index, &transfer).await?,
            None => return Ok(false),
        },
        () = interest.changed() => {}
    }
    Ok(true)
}

/// Sends one transfer. The dongle stalls the request while its queue is full, which is no reason to
/// give up the endpoint.
async fn send(iface: &Interface, index: u16, transfer: &[u8]) -> Result<(), TransferError> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        let request = ControlOut {
            control_type: ControlType::Vendor,
            recipient: Recipient::Interface,
            request: EP0_SEND,
            value: 0,
            index,
            data: transfer,
        };
        match iface.control_out(request, SEND_TIMEOUT).await {
            Err(TransferError::Stall) if Instant::now() < deadline => {
                debug!("the dongle's request queue is full");
                tokio::time::sleep(BUSY_BACKOFF).await;
            }
            result => return result,
        }
    }
}

/// One poll slice. `None` when nothing arrived.
async fn poll(iface: &Interface, index: u16) -> Result<Option<Vec<u8>>, TransferError> {
    let reply = match iface
        .control_in(
            ControlIn {
                control_type: ControlType::Vendor,
                recipient: Recipient::Interface,
                request: EP0_RECV,
                value: 0,
                index,
                length: RECV_BUFFER_LENGTH,
            },
            POLL_SLICE,
        )
        .await
    {
        Ok(data) => data,
        // The slice ran out with nothing queued.
        Err(TransferError::Cancelled) => return Ok(None),
        Err(e) => return Err(e),
    };
    if reply.is_empty() {
        tokio::time::sleep(EMPTY_POLL_BACKOFF).await;
        return Ok(None);
    }
    Ok(Some(reply))
}
