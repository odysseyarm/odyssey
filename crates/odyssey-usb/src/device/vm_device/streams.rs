//! Report subscriptions of one unit.
//!
//! A unit sends each report stream once, whoever listens. The host keeps at most one subscriber
//! per [`StreamKind`], tells the unit to start sending when the first opens, and tells it to
//! stop when the subscriber is dropped.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};

use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::{HostMsg, Request, Stream as WireStream, StreamAction, StreamUpdate};
use odyssey_protocol::{
    BatteryReport, ImpactReport, ImuBatch, ImuReport, MarkersReport, SpotsReport,
};
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tracing::{debug, warn};

use super::Core;
use crate::{Error, Result};

/// Reports a subscriber may have queued before new ones are dropped.
const STREAM_REPLY_BUFFER: usize = 100;
const KINDS: usize = 5;

/// A report stream of a unit. Marker reports of every form, including the two-sensor legacy
/// one, share [`Self::Markers`], as the unit sends one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Markers,
    Imu,
    Impact,
    Battery,
    Spots,
}

impl StreamKind {
    const fn index(self) -> usize {
        self as usize
    }

    const fn wire(self) -> WireStream {
        match self {
            Self::Markers => WireStream::Markers,
            Self::Imu => WireStream::Imu,
            Self::Impact => WireStream::Impact,
            Self::Battery => WireStream::Battery,
            Self::Spots => WireStream::Spots,
        }
    }
}

/// One marker report of either form the unit can send.
#[derive(Clone, Debug)]
pub enum MarkerReport {
    Current(MarkersReport),
    Legacy(CombinedMarkersReport),
}

/// The motion over one reporting interval, in either form a unit can send.
#[derive(Clone, Debug)]
pub enum MotionReport {
    /// The mean over the interval.
    Mean(ImuReport),
    /// Every sample of the interval.
    Samples(ImuBatch),
}

impl MotionReport {
    /// Returns one report per measurement the unit sent, in order.
    #[must_use]
    pub fn into_reports(self) -> Vec<ImuReport> {
        match self {
            Self::Mean(report) => vec![report],
            Self::Samples(batch) => batch.reports().collect(),
        }
    }
}

/// One report as a unit sends it, except that sparse markers are already expanded.
#[derive(Clone, Debug)]
pub(super) enum Report {
    Markers(MarkersReport),
    Combined(CombinedMarkersReport),
    Motion(MotionReport),
    Impact(ImpactReport),
    Battery(BatteryReport),
    Spots(SpotsReport),
}

impl Report {
    pub(super) const fn kind(&self) -> StreamKind {
        match self {
            Self::Markers(_) | Self::Combined(_) => StreamKind::Markers,
            Self::Motion(_) => StreamKind::Imu,
            Self::Impact(_) => StreamKind::Impact,
            Self::Battery(_) => StreamKind::Battery,
            Self::Spots(_) => StreamKind::Spots,
        }
    }
}

#[derive(Debug)]
struct Subscription {
    generation: u64,
    sender: mpsc::Sender<Report>,
}

#[derive(Debug, Default)]
pub(super) struct Streams {
    slots: Mutex<[Option<Subscription>; KINDS]>,
    /// Serializes opening and clearing, which each talk to the unit.
    pub(super) control: tokio::sync::Mutex<()>,
    next_generation: AtomicU64,
}

impl Streams {
    pub(super) fn deliver(&self, report: Report) {
        let kind = report.kind();
        let slots = self.slots.lock();
        let Some(subscription) = &slots[kind.index()] else {
            return;
        };
        if subscription.sender.try_send(report).is_err() {
            debug!("{kind:?} report dropped: the subscriber is full or gone");
        }
    }

    /// Forgets every subscription without telling the unit. Guards of the old subscriptions
    /// then stop nothing.
    pub(super) fn clear(&self) {
        let mut slots = self.slots.lock();
        for slot in slots.iter_mut() {
            *slot = None;
        }
    }
}

impl Core {
    /// Subscribes to `kind` and has the unit start the stream.
    pub(super) async fn open_stream(self: &Arc<Self>, kind: StreamKind) -> Result<ReportStream> {
        let _control = self.streams.control.lock().await;
        let (sender, receiver) = mpsc::channel(STREAM_REPLY_BUFFER);
        let generation = {
            let mut slots = self.streams.slots.lock();
            if slots[kind.index()].is_some() {
                return Err(Error::StreamOpen(kind));
            }
            let generation = self.streams.next_generation.fetch_add(1, Ordering::Relaxed);
            slots[kind.index()] = Some(Subscription { generation, sender });
            generation
        };
        // Built before the cancellable request: dropping this future releases the slot.
        let stream = ReportStream {
            receiver: ReceiverStream::new(receiver),
            _guard: StreamGuard {
                core: Arc::downgrade(self),
                kind,
                generation,
            },
        };
        self.request_ok(Request::StreamUpdate(StreamUpdate {
            stream: kind.wire(),
            action: StreamAction::Enable,
        }))
        .await?;
        Ok(stream)
    }

    /// Stops every stream, re-sending until the unit acknowledges, and drops the subscriptions.
    pub(super) async fn clear_streams(&self) -> Result<()> {
        let _control = self.streams.control.lock().await;
        self.disable_all_streams().await?;
        self.streams.clear();
        Ok(())
    }
}

/// The reports of one stream kind. Dropping it tells the unit to stop sending them.
#[derive(Debug)]
pub(super) struct ReportStream {
    receiver: ReceiverStream<Report>,
    _guard: StreamGuard,
}

impl Stream for ReportStream {
    type Item = Report;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Report>> {
        Pin::new(&mut self.get_mut().receiver).poll_next(cx)
    }
}

#[derive(Debug)]
struct StreamGuard {
    core: Weak<Core>,
    kind: StreamKind,
    generation: u64,
}

impl StreamGuard {
    fn is_current(&self, slot: Option<&Subscription>) -> bool {
        slot.is_some_and(|subscription| subscription.generation == self.generation)
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let Some(core) = self.core.upgrade() else {
            return;
        };
        let mut slots = core.streams.slots.lock();
        if !self.is_current(slots[self.kind.index()].as_ref()) {
            return;
        }
        let disable = core.tx.encode(&HostMsg::Request {
            id: core.requests.detached_id(),
            body: Request::StreamUpdate(StreamUpdate {
                stream: self.kind.wire(),
                action: StreamAction::Disable,
            }),
        });
        let transfer = match disable {
            Ok(transfer) => transfer,
            Err(error) => {
                warn!("cannot encode Disable for {:?}: {error}", self.kind);
                slots[self.kind.index()] = None;
                return;
            }
        };
        // Keep the kind reserved until Disable is queued. Otherwise an immediate replacement
        // can queue Enable before this Disable and be stopped by the old subscription.
        let transfer = match core.tx.writer.try_send(transfer) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {
                slots[self.kind.index()] = None;
                return;
            }
            Err(mpsc::error::TrySendError::Full(transfer)) => transfer,
        };
        drop(slots);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            warn!("cannot queue Disable for {:?} without a runtime", self.kind);
            core.streams.slots.lock()[self.kind.index()] = None;
            return;
        };
        let (kind, generation) = (self.kind, self.generation);
        runtime.spawn(async move {
            let permit = core.tx.writer.reserve().await;
            let mut slots = core.streams.slots.lock();
            // A global reset may have superseded this subscription during the wait.
            if slots[kind.index()]
                .as_ref()
                .is_some_and(|subscription| subscription.generation == generation)
            {
                if let Ok(permit) = permit {
                    permit.send(transfer);
                }
                slots[kind.index()] = None;
            }
        });
    }
}
