//! Queues between the BLE L2CAP channels and the request handlers: one receive and one send
//! queue each for the control and the data channel.
//!
//! The peripheral moves messages between these queues and L2CAP. Object mode and the device
//! control task read requests from them and queue replies, events and reports.

use core::sync::atomic::{AtomicU32, Ordering};

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::{Channel, TrySendError};
use odyssey_protocol::v1::rpc::ERROR_KEY;
use odyssey_protocol::v1::{Error, HostMsg, UnitMsg};
use report_queue::ReportQueue;

/// Host messages received on the control L2CAP channel. 16 deep to match the initial L2CAP
/// credits.
pub type L2capControlRxChannel = Channel<CriticalSectionRawMutex, HostMsg, 16>;

/// Host messages received on the data L2CAP channel.
pub type L2capDataRxChannel = Channel<CriticalSectionRawMutex, HostMsg, 16>;

/// Responses and events to send on the control L2CAP channel. 16 deep absorbs a burst of
/// queries.
pub type L2capControlTxChannel = Channel<CriticalSectionRawMutex, UnitMsg, 16>;

/// Reports to send on the data L2CAP channel. Room for six camera frames with their motion, 33 ms
/// at 180 frames a second. One transfer takes as many as fit, and a stalled link loses the oldest.
pub type L2capDataTxQueue = ReportQueue<CriticalSectionRawMutex, 12>;

static L2CAP_CONTROL_RX: L2capControlRxChannel = Channel::new();
static L2CAP_DATA_RX: L2capDataRxChannel = Channel::new();
static L2CAP_CONTROL_TX: L2capControlTxChannel = Channel::new();
static L2CAP_DATA_TX: L2capDataTxQueue = ReportQueue::new();

/// Raised when nothing is left to wait for in the control queue: the writer sent its last message,
/// or the session ended.
pub(super) static CONTROL_TX_DRAINED: embassy_sync::signal::Signal<CriticalSectionRawMutex, ()> =
    embassy_sync::signal::Signal::new();

static SESSION_GENERATION: AtomicU32 = AtomicU32::new(0);

/// Returns a counter that changes whenever a BLE session starts or ends, including while a
/// request handler awaits I/O.
pub fn session_generation() -> u32 {
    SESSION_GENERATION.load(Ordering::Relaxed)
}

/// Refuses request `id`, which the reader could not decode, on the control channel.
pub(crate) fn refuse(id: u16) {
    let refusal = UnitMsg::Response {
        id,
        key: ERROR_KEY,
        result: Err(Error::Unsupported),
    };
    if L2CAP_CONTROL_TX.try_send(refusal).is_err() {
        defmt::warn!("BLE control queue full, dropping a refusal");
    }
}

/// Called by the control writer after a message went out on L2CAP.
pub(crate) fn control_sent(queue_empty: bool) {
    if queue_empty {
        CONTROL_TX_DRAINED.signal(());
    }
}

/// Queues `msg` on the control channel and waits until it has been written to L2CAP, so the
/// caller may drop the link next. Gives up when the session ends, and after the writer's own send
/// timeout.
pub async fn send_control_flushed(msg: UnitMsg) {
    CONTROL_TX_DRAINED.reset();
    L2CAP_CONTROL_TX.send(msg).await;
    if !super::peripheral::is_connected() {
        return;
    }
    let _ = embassy_time::with_timeout(
        embassy_time::Duration::from_secs(6),
        CONTROL_TX_DRAINED.wait(),
    )
    .await;
}
#[derive(Debug)]
pub struct L2capChannels {
    pub control_rx: &'static L2capControlRxChannel,
    pub data_rx: &'static L2capDataRxChannel,
    pub control_tx: &'static L2capControlTxChannel,
    pub data_tx: &'static L2capDataTxQueue,
}

impl L2capChannels {
    /// Queues `msg` for the central on the data channel when it is a report and on the control
    /// channel otherwise.
    ///
    /// # Errors
    ///
    /// Returns the message when the control queue is full. The data queue makes room.
    pub fn try_send(&self, msg: UnitMsg) -> Result<(), TrySendError<UnitMsg>> {
        if msg.is_report() {
            self.data_tx.push(msg);
            Ok(())
        } else {
            self.control_tx.try_send(msg)
        }
    }

    /// Invalidates in-flight replies and empties all four queues at each BLE session boundary,
    /// so a central never receives messages queued or still being handled for an earlier session.
    pub fn drain(&self) {
        SESSION_GENERATION.fetch_add(1, Ordering::Relaxed);
        self.control_rx.clear();
        self.data_rx.clear();
        self.control_tx.clear();
        self.data_tx.clear();
        CONTROL_TX_DRAINED.signal(());
    }
}

/// Returns the statically allocated L2CAP bridge channels.
pub fn channels() -> L2capChannels {
    L2capChannels {
        control_rx: &L2CAP_CONTROL_RX,
        data_rx: &L2CAP_DATA_RX,
        control_tx: &L2CAP_CONTROL_TX,
        data_tx: &L2CAP_DATA_TX,
    }
}
