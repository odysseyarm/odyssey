//! A copy of the `embassy_time` timer that the panic handler can poll with a no-op waker.

use core::pin::Pin;
use core::task::{Context, Poll, Waker};

use embassy_time::{Duration, Instant};

/// Copy of [`embassy_time::Timer`] that can be polled with [`NOOP_WAKER`], as
/// the panic handler does: it skips scheduling a wake for that waker.
pub(super) struct Timer {
    expires_at: Instant,
    yielded_once: bool,
}
impl Timer {
    /// Returns a timer that expires after `millis` milliseconds.
    pub(super) fn after_millis(millis: u64) -> Self {
        Self {
            expires_at: Instant::now() + Duration::from_millis(millis),
            yielded_once: false,
        }
    }
}

impl Future for Timer {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.yielded_once && self.expires_at <= Instant::now() {
            return Poll::Ready(());
        }
        if cx.waker() as *const Waker != NOOP_WAKER as *const Waker {
            defmt::trace!("schedule wake");
            embassy_time_driver::schedule_wake(self.expires_at.as_ticks(), cx.waker());
        }
        self.yielded_once = true;
        Poll::Pending
    }
}

// One static so the timer can recognise it by address.
pub(super) static NOOP_WAKER: &'static Waker = Waker::noop();
