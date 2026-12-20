//! A copy of the `embassy_time` timer that the panic handler can poll with a no-op waker.

#![allow(unused)]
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
    /// Returns a timer that expires at `expires_at`, or right away if that instant has passed.
    pub(super) fn at(expires_at: Instant) -> Self {
        Self {
            expires_at,
            yielded_once: false,
        }
    }

    /// Returns a timer that expires after `duration`.
    ///
    /// # Examples
    /// ``` no_run
    /// use embassy_time::{Duration, Timer};
    ///
    /// #[embassy_executor::task]
    /// async fn demo_sleep_seconds() {
    ///     // suspend this task for one second.
    ///     Timer::after(Duration::from_secs(1)).await;
    /// }
    /// ```
    pub(super) fn after(duration: Duration) -> Self {
        Self {
            expires_at: Instant::now() + duration,
            yielded_once: false,
        }
    }

    /// Returns a timer that expires after `ticks` ticks.
    ///
    /// Same as [`Timer::after`] with [`Duration::from_ticks`].
    #[inline]
    pub(super) fn after_ticks(ticks: u64) -> Self {
        Self::after(Duration::from_ticks(ticks))
    }

    /// Returns a timer that expires after `nanos` nanoseconds.
    ///
    /// Same as [`Timer::after`] with [`Duration::from_nanos`].
    #[inline]
    pub(super) fn after_nanos(nanos: u64) -> Self {
        Self::after(Duration::from_nanos(nanos))
    }

    /// Returns a timer that expires after `micros` microseconds.
    ///
    /// Same as [`Timer::after`] with [`Duration::from_micros`].
    #[inline]
    pub(super) fn after_micros(micros: u64) -> Self {
        Self::after(Duration::from_micros(micros))
    }

    /// Returns a timer that expires after `millis` milliseconds.
    ///
    /// Same as [`Timer::after`] with [`Duration::from_millis`].
    #[inline]
    pub(super) fn after_millis(millis: u64) -> Self {
        Self::after(Duration::from_millis(millis))
    }

    /// Returns a timer that expires after `secs` seconds.
    ///
    /// Same as [`Timer::after`] with [`Duration::from_secs`].
    #[inline]
    pub(super) fn after_secs(secs: u64) -> Self {
        Self::after(Duration::from_secs(secs))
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
