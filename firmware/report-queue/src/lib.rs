//! The reports that a tracker has yet to send.
//!
//! A link that stalls makes them wait. Old camera frames and old motion are worth less than new
//! ones, so a full queue gives up its oldest. Embassy's `Channel` can only refuse the newest.

#![no_std]

use core::cell::RefCell;
use core::future::poll_fn;
use core::task::{Context, Poll};

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::waitqueue::WakerRegistration;
use heapless::Deque;
use odyssey_protocol::v1::UnitMsg;

/// Up to `N` reports, sent in the order in which they came.
///
/// Any number of tasks can add reports. One task takes them.
#[derive(Debug)]
pub struct ReportQueue<M: RawMutex, const N: usize> {
    state: Mutex<M, RefCell<State<N>>>,
}

#[derive(Debug)]
struct State<const N: usize> {
    waiting: Deque<UnitMsg, N>,
    receiver: WakerRegistration,
}

impl<M: RawMutex, const N: usize> ReportQueue<M, N> {
    /// Creates an empty queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RefCell::new(State {
                waiting: Deque::new(),
                receiver: WakerRegistration::new(),
            })),
        }
    }

    /// Adds `report`. A full queue drops its oldest report for it, but never an impact: a shot
    /// happens once, and the next frame does not make up for it.
    ///
    /// A queue full of impacts drops `report`.
    pub fn push(&self, report: UnitMsg) {
        self.with(|state| {
            if state.waiting.is_full() && !state.drop_oldest() {
                return;
            }
            if state.waiting.push_back(report).is_err() {
                unreachable!("the queue has room");
            }
            state.receiver.wake();
        });
    }

    /// Waits for a report and takes the oldest one. No report is lost if the future is dropped.
    pub async fn receive(&self) -> UnitMsg {
        poll_fn(|context| self.poll_receive(context)).await
    }

    /// Takes the oldest report, if there is one.
    pub fn try_receive(&self) -> Option<UnitMsg> {
        self.with(|state| state.waiting.pop_front())
    }

    /// Drops every report.
    pub fn clear(&self) {
        self.with(|state| state.waiting.clear());
    }

    fn poll_receive(&self, context: &Context<'_>) -> Poll<UnitMsg> {
        self.with(|state| {
            if let Some(report) = state.waiting.pop_front() {
                return Poll::Ready(report);
            }
            state.receiver.register(context.waker());
            Poll::Pending
        })
    }

    fn with<R>(&self, f: impl FnOnce(&mut State<N>) -> R) -> R {
        self.state.lock(|state| f(&mut state.borrow_mut()))
    }
}

impl<M: RawMutex, const N: usize> Default for ReportQueue<M, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> State<N> {
    /// Drops the oldest report that is not an impact. Returns whether there was one.
    fn drop_oldest(&mut self) -> bool {
        #[cfg(feature = "defmt")]
        defmt::warn!("Report queue full, dropping the oldest report");
        let mut reports = self.waiting.iter();
        let Some(oldest) = reports.position(|it| !matches!(it, UnitMsg::ImpactReport(_))) else {
            return false;
        };
        // Only impacts are in front of it. They keep their order.
        for index in (0..oldest).rev() {
            self.waiting.swap(index, index + 1);
        }
        self.waiting.pop_front();
        true
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use embassy_futures::join::join;
    use embassy_futures::{block_on, poll_once};
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use odyssey_protocol::{ImpactReport, ImuBatch, List, SparseMarkersReport};

    use super::*;

    type Queue = ReportQueue<NoopRawMutex, 4>;

    /// A report's kind and time, because `UnitMsg` cannot be compared.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Sent {
        Motion(u32),
        Frame(u32),
        Impact(u32),
    }
    use Sent::{Frame, Impact, Motion};

    impl From<Sent> for UnitMsg {
        fn from(sent: Sent) -> Self {
            match sent {
                Motion(timestamp) => Self::ImuBatch(ImuBatch {
                    timestamp,
                    ..ImuBatch::default()
                }),
                Frame(timestamp) => Self::SparseMarkersReport(SparseMarkersReport {
                    timestamp,
                    mask: 0,
                    points: List::default(),
                }),
                Impact(timestamp) => Self::ImpactReport(ImpactReport { timestamp }),
            }
        }
    }

    fn sent(message: UnitMsg) -> Sent {
        match message {
            UnitMsg::ImuBatch(batch) => Motion(batch.timestamp),
            UnitMsg::SparseMarkersReport(report) => Frame(report.timestamp),
            UnitMsg::ImpactReport(report) => Impact(report.timestamp),
            other => panic!("not sent here: {other:?}"),
        }
    }

    /// What a queue of four still holds after `reports`.
    fn left_of(reports: impl IntoIterator<Item = Sent>) -> Vec<Sent> {
        let queue = Queue::new();
        for report in reports {
            queue.push(report.into());
        }
        core::iter::from_fn(|| queue.try_receive())
            .map(sent)
            .collect()
    }

    #[test]
    fn a_full_queue_gives_up_its_oldest_reports() {
        let reports = (1..=5).flat_map(|at| [Motion(at), Frame(at)]);
        assert_eq!(left_of(reports), [Motion(4), Frame(4), Motion(5), Frame(5)]);
    }

    #[test]
    fn an_impact_outlasts_the_reports_around_it() {
        let reports = [Motion(1), Impact(2), Frame(3), Impact(4)]
            .into_iter()
            .chain((5..=9).map(Motion));
        assert_eq!(
            left_of(reports),
            [Impact(2), Impact(4), Motion(8), Motion(9)]
        );
    }

    #[test]
    fn a_queue_full_of_impacts_keeps_them() {
        let reports = (1..=4).map(Impact).chain([Motion(5), Impact(6)]);
        assert_eq!(left_of(reports), [1, 2, 3, 4].map(Impact));
    }

    #[test]
    fn receiving_waits_for_a_report() {
        let queue = Queue::new();
        assert!(poll_once(queue.receive()).is_pending());
        let ((), received) = block_on(join(
            async {
                embassy_futures::yield_now().await;
                queue.push(Frame(1).into());
            },
            queue.receive(),
        ));
        assert_eq!(sent(received), Frame(1));
        queue.push(Frame(2).into());
        queue.clear();
        assert!(queue.try_receive().is_none());
    }
}
