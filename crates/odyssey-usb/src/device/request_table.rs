//! Matches a response to the request waiting for it by id.
//!
//! Ids are 16-bit and never 0. They count up and wrap, skipping ids still in flight, so an id
//! is not reused for 65535 requests and a late answer to a timed-out request finds no waiter.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use odyssey_protocol::v1;
use parking_lot::Mutex;
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;
use tokio::time::Instant;

use crate::{Error, Result};

/// Requests that may wait for an answer at once.
const MAX_IN_FLIGHT: usize = 64;

type Answer<T> = Result<T>;

struct Inner<T> {
    next: u16,
    closed: bool,
    waiting: HashMap<u16, (v1::rpc::WireKey, oneshot::Sender<Answer<T>>)>,
}

impl<T> Inner<T> {
    /// The next id that is not 0 and not in flight.
    fn next_id(&mut self) -> u16 {
        loop {
            let id = self.next;
            self.next = self.next.wrapping_add(1);
            if id != 0 && !self.waiting.contains_key(&id) {
                return id;
            }
        }
    }
}

pub(super) struct RequestTable<T> {
    inner: Mutex<Inner<T>>,
}

impl<T> std::fmt::Debug for RequestTable<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestTable").finish_non_exhaustive()
    }
}

impl<T> RequestTable<T> {
    pub(super) fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next: 1,
                closed: false,
                waiting: HashMap::new(),
            }),
        }
    }

    /// Reserves an id, sends the request under it with `send`, and waits for the answer.
    ///
    /// `timeout` covers both: a peer that stops reading its transfers fills the queue that `send`
    /// waits on.
    ///
    /// # Errors
    /// Returns [`Error::Closed`] once the link is gone, [`Error::Busy`] while too many requests
    /// wait, [`Error::Timeout`], or the error of `send` or of the peer.
    pub(super) async fn exchange(
        self: &Arc<Self>,
        key: v1::rpc::WireKey,
        timeout: Duration,
        send: impl AsyncFnOnce(u16) -> Result<()>,
    ) -> Result<T> {
        let (slot, answer) = self.reserve(key)?;
        tokio::time::timeout(timeout, async {
            send(slot.id).await?;
            answer.await.map_err(|_closed| Error::Closed)?
        })
        .await
        .map_err(|_elapsed| Error::Timeout(timeout))?
    }

    /// Reserves an id and sends the request under it with `send`, but leaves it to the caller to
    /// look for the answer.
    ///
    /// # Errors
    /// Returns [`Error::Closed`] once the link is gone, [`Error::Busy`] while too many requests
    /// wait, or the error of `send`.
    pub(super) fn start(
        self: &Arc<Self>,
        key: v1::rpc::WireKey,
        timeout: Duration,
        send: impl FnOnce(u16) -> Result<()>,
    ) -> Result<Started<T>> {
        let (slot, answer) = self.reserve(key)?;
        send(slot.id)?;
        Ok(Started {
            _slot: slot,
            answer,
            until: Instant::now() + timeout,
        })
    }

    /// Reserves an id for a request that expects one answer.
    fn reserve(
        self: &Arc<Self>,
        key: v1::rpc::WireKey,
    ) -> Result<(Slot<T>, oneshot::Receiver<Answer<T>>)> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if inner.waiting.len() >= MAX_IN_FLIGHT {
            return Err(Error::Busy);
        }
        let id = inner.next_id();
        let (sender, receiver) = oneshot::channel();
        inner.waiting.insert(id, (key, sender));
        Ok((
            Slot {
                table: Arc::clone(self),
                id,
            },
            receiver,
        ))
    }

    /// An id for a request nobody waits on. Its answer is dropped on arrival.
    pub(super) fn detached_id(&self) -> u16 {
        self.inner.lock().next_id()
    }

    /// Hands `answer` to the request with `id`. Returns whether one was waiting.
    pub(super) fn deliver(
        &self,
        id: u16,
        key: v1::rpc::WireKey,
        answer: std::result::Result<T, v1::Error>,
    ) -> bool {
        let Some((expected_key, sender)) = self.inner.lock().waiting.remove(&id) else {
            return false;
        };
        if answer.is_ok() && key != expected_key {
            let _ = sender.send(Err(Error::unexpected(&key)));
            return true;
        }
        sender.send(answer.map_err(Error::Device)).is_ok()
    }

    /// Fails the request to which an unreadable reply belongs.
    pub(super) fn reject_reply(&self, id: u16) {
        let pending = self.inner.lock().waiting.remove(&id);
        if let Some((_, sender)) = pending {
            let _ = sender.send(Err(Error::unexpected(&"invalid RPC reply payload or key")));
        }
    }

    /// Fails every waiting request and refuses new ones.
    pub(super) fn close(&self) {
        let mut inner = self.inner.lock();
        inner.closed = true;
        inner.waiting.clear();
    }
}

/// A request that was sent, and that nobody waits for.
#[derive(Debug)]
pub(super) struct Started<T> {
    _slot: Slot<T>,
    answer: oneshot::Receiver<Answer<T>>,
    until: Instant,
}

impl<T> Started<T> {
    /// Whether the answer can still come.
    pub(super) fn is_waiting(&mut self) -> bool {
        Instant::now() < self.until && matches!(self.answer.try_recv(), Err(TryRecvError::Empty))
    }
}

/// A reserved id. Dropping it releases the id, so a cancelled request leaks nothing.
#[derive(Debug)]
struct Slot<T> {
    table: Arc<RequestTable<T>>,
    id: u16,
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        self.table.inner.lock().waiting.remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_never_zero_and_skip_ids_in_flight() {
        let table = Arc::new(RequestTable::<()>::new());
        table.inner.lock().next = u16::MAX;
        let (first, _first_rx) = table.reserve([0; 4]).unwrap();
        let (second, _second_rx) = table.reserve([0; 4]).unwrap();
        assert_eq!((first.id, second.id), (u16::MAX, 1));
        table.inner.lock().next = 1;
        let (third, _third_rx) = table.reserve([0; 4]).unwrap();
        assert_eq!(third.id, 2, "id 1 is still in flight");
    }

    #[tokio::test]
    async fn an_answer_reaches_only_the_request_with_its_id() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, receiver) = table.reserve([0; 4]).unwrap();
        assert!(!table.deliver(slot.id.wrapping_add(1), [0; 4], Ok(9)));
        assert!(table.deliver(slot.id, [0; 4], Ok(7)));
        assert_eq!(receiver.await.unwrap().unwrap(), 7);
    }

    #[tokio::test]
    async fn a_success_with_the_wrong_key_fails_immediately() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, receiver) = table.reserve([1; 4]).unwrap();
        assert!(table.deliver(slot.id, [2; 4], Ok(7)));
        assert!(matches!(
            receiver.await.unwrap(),
            Err(Error::UnexpectedReply(_))
        ));
    }

    #[tokio::test]
    async fn a_generic_wire_error_reaches_the_waiting_request() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, receiver) = table.reserve([1; 4]).unwrap();
        assert!(table.deliver(slot.id, v1::rpc::ERROR_KEY, Err(v1::Error::Unsupported),));
        assert!(matches!(
            receiver.await.unwrap(),
            Err(Error::Device(v1::Error::Unsupported))
        ));
    }

    #[test]
    fn a_dropped_slot_releases_its_id_and_a_late_answer_is_dropped() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, _receiver) = table.reserve([0; 4]).unwrap();
        let id = slot.id;
        drop(slot);
        assert!(!table.deliver(id, [0; 4], Ok(1)));
    }

    #[test]
    fn the_table_bounds_requests_in_flight_and_refuses_after_close() {
        let table = Arc::new(RequestTable::<()>::new());
        let held: Vec<_> = (0..MAX_IN_FLIGHT)
            .map(|_| table.reserve([0; 4]).unwrap())
            .collect();
        assert!(matches!(table.reserve([0; 4]), Err(Error::Busy)));
        drop(held);
        table.close();
        assert!(matches!(table.reserve([0; 4]), Err(Error::Closed)));
    }
}
