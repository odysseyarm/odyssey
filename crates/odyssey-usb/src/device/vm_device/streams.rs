//! Report subscriptions of one unit.
//!
//! A unit sends each report stream once, whoever listens. The host keeps at most one subscriber
//! per [`StreamKind`], tells the unit to start sending when it opens, and tells it to stop when
//! the subscriber is dropped. One subscriber can take several kinds, and then gets the reports
//! of a transfer together and in order.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use futures::stream;
use odyssey_protocol::legacy::CombinedMarkersReport;
use odyssey_protocol::v1::{HostMsg, Request, Stream as WireStream, StreamAction, StreamUpdate};
use odyssey_protocol::{
    BatteryReport, ImpactReport, ImuBatch, ImuReport, MarkersReport, SpotsReport,
};
use parking_lot::Mutex;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tokio_stream::Stream;
use tracing::{Instrument as _, warn};

use super::Core;
use crate::{Error, Result};

/// Transfers that wait for a subscriber before the oldest ones are dropped.
pub(super) const STREAM_BUFFER: usize = 128;

/// How often the log says that a subscriber is still too slow.
const LOSS_REPEAT: Duration = Duration::from_secs(10);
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

/// The motion in one message, in either form a unit can send.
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
pub enum Report {
    Markers(MarkerReport),
    Motion(MotionReport),
    Impact(ImpactReport),
    Battery(BatteryReport),
    Spots(SpotsReport),
}

impl Report {
    const fn kind(&self) -> StreamKind {
        match self {
            Self::Markers(_) => StreamKind::Markers,
            Self::Motion(_) => StreamKind::Imu,
            Self::Impact(_) => StreamKind::Impact,
            Self::Battery(_) => StreamKind::Battery,
            Self::Spots(_) => StreamKind::Spots,
        }
    }
}

/// A subscriber's hold on one stream kind. The kinds of one subscriber share their generation.
#[derive(Debug)]
struct Subscription {
    generation: u64,
    /// The newest transfers push out the oldest, as in the unit's own queue: a subscriber that
    /// comes back needs to know how things are now.
    sender: broadcast::Sender<Vec<Report>>,
}

#[derive(Debug, Default)]
pub(super) struct Streams {
    slots: Mutex<[Option<Subscription>; KINDS]>,
    /// Serializes opening and clearing, which each talk to the unit.
    pub(super) control: tokio::sync::Mutex<()>,
    next_generation: AtomicU64,
}

impl Streams {
    /// Hands each subscriber its share of the `reports` of one transfer, in order.
    pub(super) fn deliver(&self, reports: Vec<Report>) {
        let slots = self.slots.lock();
        let mut shares: Vec<(&Subscription, Vec<Report>)> = Vec::new();
        for report in reports {
            let Some(subscription) = &slots[report.kind().index()] else {
                continue;
            };
            let share = shares
                .iter_mut()
                .find(|(other, _)| other.generation == subscription.generation);
            match share {
                Some((_, share)) => share.push(report),
                None => shares.push((subscription, vec![report])),
            }
        }
        for (subscription, share) in shares {
            // Fails only if the subscriber was dropped, which frees the slot next.
            let _ = subscription.sender.send(share);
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
    /// Subscribes to `kinds` with one stream and has the unit start them. Returns the kinds that
    /// did not open as well. The stream goes on without them, and ends at once if none opened.
    pub(super) async fn open_streams(
        self: &Arc<Self>,
        kinds: &[StreamKind],
    ) -> (
        impl Stream<Item = Vec<Report>> + Send + Sync + use<>,
        Vec<(StreamKind, Error)>,
    ) {
        let (sender, receiver) = broadcast::channel(STREAM_BUFFER);
        let generation = self.streams.next_generation.fetch_add(1, Ordering::Relaxed);
        let mut subscriber = Subscriber {
            unit: self.hello.get().map(|hello| hello.serial),
            receiver,
            loss: None,
            guards: Vec::new(),
        };
        let mut failed = Vec::new();
        for &kind in kinds {
            let subscription = Subscription {
                generation,
                sender: sender.clone(),
            };
            match self.subscribe(kind, subscription).await {
                Ok(guard) => subscriber.guards.push(guard),
                Err(error) => failed.push((kind, error)),
            }
        }
        let stream = stream::unfold(subscriber, async |mut subscriber| {
            Some((subscriber.next().await?, subscriber))
        });
        (Box::pin(stream), failed)
    }

    async fn subscribe(
        self: &Arc<Self>,
        kind: StreamKind,
        subscription: Subscription,
    ) -> Result<StreamGuard> {
        let _control = self.streams.control.lock().await;
        let generation = subscription.generation;
        match &mut self.streams.slots.lock()[kind.index()] {
            Some(_) => return Err(Error::StreamOpen(kind)),
            free => *free = Some(subscription),
        }
        // Built before the cancellable request: dropping this future releases the slot.
        let guard = StreamGuard {
            core: Arc::downgrade(self),
            kind,
            generation,
        };
        self.request_ok(Request::StreamUpdate(StreamUpdate {
            stream: kind.wire(),
            action: StreamAction::Enable,
        }))
        .await?;
        Ok(guard)
    }

    /// Stops every stream, re-sending until the unit acknowledges, and drops the subscriptions.
    pub(super) async fn clear_streams(&self) -> Result<()> {
        let _control = self.streams.control.lock().await;
        self.disable_all_streams().await?;
        self.streams.clear();
        Ok(())
    }
}

/// Transfers that were dropped because their subscriber was too slow.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Loss {
    transfers: u64,
    /// When the first of them was missed.
    since: Instant,
}

impl Loss {
    fn add(loss: &mut Option<Self>, transfers: u64) {
        let loss = loss.get_or_insert_with(|| Self {
            transfers: 0,
            since: Instant::now(),
        });
        loss.transfers += transfers;
    }

    /// Takes what the log has to tell: everything once the subscriber caught up, and what was lost
    /// so far every now and then until it does.
    fn take_due(loss: &mut Option<Self>, caught_up: bool) -> Option<u64> {
        loss.take_if(|loss| caught_up || loss.since.elapsed() >= LOSS_REPEAT)
            .map(|loss| loss.transfers)
    }
}

/// Reads the reports of one subscriber, those of a transfer together. Dropping it tells the unit
/// to stop sending them.
struct Subscriber {
    unit: Option<[u8; 6]>,
    receiver: broadcast::Receiver<Vec<Report>>,
    loss: Option<Loss>,
    guards: Vec<StreamGuard>,
}

impl Subscriber {
    async fn next(&mut self) -> Option<Vec<Report>> {
        loop {
            if let Some(lost) = Loss::take_due(&mut self.loss, self.receiver.is_empty()) {
                let kinds: Vec<_> = self.guards.iter().map(|guard| guard.kind).collect();
                warn!(
                    "Lost the oldest {lost} transfers with {kinds:?} reports of unit {:02x?}, \
                     because they were read too slowly",
                    self.unit
                );
            }
            match self.receiver.recv().await {
                Ok(reports) => return Some(reports),
                Err(RecvError::Lagged(transfers)) => Loss::add(&mut self.loss, transfers),
                Err(RecvError::Closed) => return None,
            }
        }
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
        runtime.spawn(
            async move {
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
            }
            .in_current_span(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_loss_is_told_once_it_is_over_and_every_ten_seconds_until_then() {
        let mut loss = None;
        assert_eq!(Loss::take_due(&mut loss, true), None);

        Loss::add(&mut loss, 3);
        assert_eq!(Loss::take_due(&mut loss, false), None);
        Loss::add(&mut loss, 4);
        assert_eq!(Loss::take_due(&mut loss, true), Some(7));
        assert_eq!(Loss::take_due(&mut loss, true), None, "told already");

        let mut told = Vec::new();
        for second in 0..25 {
            Loss::add(&mut loss, 1);
            told.extend(Loss::take_due(&mut loss, false).map(|lost| (second, lost)));
            tokio::time::advance(Duration::from_secs(1)).await;
        }
        assert_eq!(told, [(10, 11), (21, 11)]);
        assert_eq!(Loss::take_due(&mut loss, true), Some(3));
    }
}
