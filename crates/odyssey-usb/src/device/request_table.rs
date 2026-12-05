//! Matches a response to the request waiting for it by id.
//!
//! Ids are 16-bit and never 0. They count up and wrap, skipping ids still in flight, so an id
//! is not reused for 65535 requests and a late answer to a timed-out request finds no waiter.

use std::collections::HashMap;
use std::sync::Arc;

use odyssey_protocol::v1;
use parking_lot::Mutex;
use tokio::sync::oneshot;

use crate::{Error, Result};

/// Requests that may wait for an answer at once.
const MAX_IN_FLIGHT: usize = 64;

pub(super) type Answer<T> = std::result::Result<T, v1::Error>;

struct Inner<T> {
    next: u16,
    closed: bool,
    waiting: HashMap<u16, oneshot::Sender<Answer<T>>>,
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

    /// Reserves an id for a request that expects one answer.
    ///
    /// # Errors
    /// [`Error::Closed`] once the link is gone, [`Error::Busy`] while too many requests wait.
    pub(super) fn reserve(self: &Arc<Self>) -> Result<(Slot<T>, oneshot::Receiver<Answer<T>>)> {
        let mut inner = self.inner.lock();
        if inner.closed {
            return Err(Error::Closed);
        }
        if inner.waiting.len() >= MAX_IN_FLIGHT {
            return Err(Error::Busy);
        }
        let id = loop {
            let id = inner.next;
            inner.next = inner.next.wrapping_add(1);
            if id != 0 && !inner.waiting.contains_key(&id) {
                break id;
            }
        };
        let (sender, receiver) = oneshot::channel();
        inner.waiting.insert(id, sender);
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
        let mut inner = self.inner.lock();
        loop {
            let id = inner.next;
            inner.next = inner.next.wrapping_add(1);
            if id != 0 && !inner.waiting.contains_key(&id) {
                return id;
            }
        }
    }

    /// Hands `answer` to the request with `id`. Returns whether one was waiting.
    pub(super) fn deliver(&self, id: u16, answer: Answer<T>) -> bool {
        let Some(sender) = self.inner.lock().waiting.remove(&id) else {
            return false;
        };
        sender.send(answer).is_ok()
    }

    /// Fails every waiting request and refuses new ones.
    pub(super) fn close(&self) {
        let mut inner = self.inner.lock();
        inner.closed = true;
        inner.waiting.clear();
    }
}

/// A reserved id. Dropping it releases the id, so a cancelled request leaks nothing.
pub(super) struct Slot<T> {
    table: Arc<RequestTable<T>>,
    pub(super) id: u16,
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
        let (first, _first_rx) = table.reserve().unwrap();
        let (second, _second_rx) = table.reserve().unwrap();
        assert_eq!((first.id, second.id), (u16::MAX, 1));
        table.inner.lock().next = 1;
        let (third, _third_rx) = table.reserve().unwrap();
        assert_eq!(third.id, 2, "id 1 is still in flight");
    }

    #[tokio::test]
    async fn an_answer_reaches_only_the_request_with_its_id() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, receiver) = table.reserve().unwrap();
        assert!(!table.deliver(slot.id.wrapping_add(1), Ok(9)));
        assert!(table.deliver(slot.id, Ok(7)));
        assert_eq!(receiver.await.unwrap(), Ok(7));
    }

    #[test]
    fn a_dropped_slot_releases_its_id_and_a_late_answer_is_dropped() {
        let table = Arc::new(RequestTable::<u8>::new());
        let (slot, _receiver) = table.reserve().unwrap();
        let id = slot.id;
        drop(slot);
        assert!(!table.deliver(id, Ok(1)));
    }

    #[test]
    fn the_table_bounds_requests_in_flight_and_refuses_after_close() {
        let table = Arc::new(RequestTable::<()>::new());
        let held: Vec<_> = (0..MAX_IN_FLIGHT)
            .map(|_| table.reserve().unwrap())
            .collect();
        assert!(matches!(table.reserve(), Err(Error::Busy)));
        drop(held);
        table.close();
        assert!(matches!(table.reserve(), Err(Error::Closed)));
    }
}
