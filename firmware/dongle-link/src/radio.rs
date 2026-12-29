use core::cell::RefCell;
use core::future::poll_fn;
use core::task::Poll;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::RawMutex;
use embassy_sync::waitqueue::MultiWakerRegistration;
use embassy_time::{Duration, Instant, Timer};
use heapless::Vec;
use odyssey_protocol::accessory::TOTAL_CAPACITY;

/// How long connects may hold the radio before the scan is due.
const MAX_WITHOUT_SCAN: Duration = Duration::from_secs(5);
/// How long a scan that is due runs. Trackers and boards advertise every 160 ms.
const SCAN_WINDOW: Duration = Duration::from_secs(2);
/// How many urgent connects may go first in a row.
const MAX_URGENT_RUN: u8 = 3;
/// How often the scan checks whether a connect is due.
const POLL: Duration = Duration::from_millis(20);

type Ticket = u32;

/// Shares the radio between the background scan and connects, of which it can do one at a time.
///
/// A connect to a device that is off holds the radio until it times out. So connects that held
/// it for long leave the scan a window before the next one. Otherwise a few devices that are off
/// would take turns without a gap, and the dongle would never find anything else.
///
/// Urgent connects are the ones somebody waits for. They go first and need not wait for the
/// scan, but only a few in a row.
#[derive(Debug)]
struct Schedule {
    /// In order of arrival, with whether each is urgent.
    waiting: Vec<(Ticket, bool), TOTAL_CAPACITY>,
    current: Option<Current>,
    next_ticket: Ticket,
    urgent_run: u8,
    /// Since when no connect holds the radio.
    free_since: Instant,
    /// How long connects have held the radio since the last full scan window.
    without_scan: Duration,
}

#[derive(Debug)]
struct Current {
    ticket: Ticket,
    since: Instant,
    /// Whether the scan has stopped, so that the connect can start.
    lent: bool,
}

impl Schedule {
    const fn new() -> Self {
        Self {
            waiting: Vec::new(),
            current: None,
            next_ticket: 0,
            urgent_run: 0,
            free_since: Instant::MIN,
            without_scan: Duration::MIN,
        }
    }

    fn join(&mut self, urgent: bool) -> Ticket {
        let ticket = self.next_ticket;
        self.next_ticket = ticket.wrapping_add(1);
        // There is a place for every link the dongle can have.
        let _ = self.waiting.push((ticket, urgent));
        ticket
    }

    /// Picks the connect that gets the radio now, if one is due.
    fn next(&mut self, now: Instant) -> Option<Ticket> {
        if self.current.is_some() {
            return None;
        }
        if now.saturating_duration_since(self.free_since) >= SCAN_WINDOW {
            self.without_scan = Duration::MIN;
        }
        let scan_due = self.without_scan > MAX_WITHOUT_SCAN;
        let urgent = self.waiting.iter().position(|&(_, urgent)| urgent);
        let other = self.waiting.iter().position(|&(_, urgent)| !urgent);
        let index = match (urgent, other) {
            (Some(urgent), _) if self.urgent_run < MAX_URGENT_RUN => urgent,
            _ if scan_due => return None,
            (_, Some(other)) => other,
            (urgent, None) => urgent?,
        };
        let (ticket, urgent) = self.waiting.remove(index);
        self.urgent_run = if urgent {
            self.urgent_run.saturating_add(1)
        } else {
            0
        };
        self.current = Some(Current {
            ticket,
            since: now,
            lent: false,
        });
        Some(ticket)
    }

    fn lend(&mut self, ticket: Ticket) {
        if let Some(current) = self.current.as_mut().filter(|c| c.ticket == ticket) {
            current.lent = true;
        }
    }

    fn may_connect(&self, ticket: Ticket) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.ticket == ticket && c.lent)
    }

    fn is_current(&self, ticket: Ticket) -> bool {
        self.current.as_ref().is_some_and(|c| c.ticket == ticket)
    }

    /// Ends a turn, or gives up waiting for one.
    fn leave(&mut self, ticket: Ticket, now: Instant) {
        self.waiting.retain(|&(waiting, _)| waiting != ticket);
        if let Some(current) = self.current.take_if(|c| c.ticket == ticket) {
            self.free_since = now;
            self.without_scan += now.saturating_duration_since(current.since);
        }
    }
}

#[derive(Debug)]
struct State {
    schedule: Schedule,
    /// Every connect and the scan.
    wakers: MultiWakerRegistration<{ TOTAL_CAPACITY + 1 }>,
}

/// The radio, shared by the scan and the tasks that connect. See [`Schedule`] for the rules.
#[derive(Debug)]
pub struct Radio<M: RawMutex>(Mutex<M, RefCell<State>>);

impl<M: RawMutex> Default for Radio<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: RawMutex> Radio<M> {
    #[must_use]
    pub const fn new() -> Self {
        Self(Mutex::new(RefCell::new(State {
            schedule: Schedule::new(),
            wakers: MultiWakerRegistration::new(),
        })))
    }

    /// Waits until the scan has stopped and it is this connect's turn. Keep the turn until the
    /// connect attempt is over.
    pub async fn turn(&self, urgent: bool) -> Turn<'_, M> {
        let ticket = self
            .0
            .lock(|state| state.borrow_mut().schedule.join(urgent));
        let turn = Turn {
            radio: self,
            ticket,
        };
        self.wait(|schedule| schedule.may_connect(ticket)).await;
        turn
    }

    /// For the scan: waits until a connect is due. Then stop the scan and [`lend`](Self::lend)
    /// the radio.
    pub async fn next(&self) -> Due {
        loop {
            let next = self
                .0
                .lock(|state| state.borrow_mut().schedule.next(Instant::now()));
            if let Some(ticket) = next {
                return Due(ticket);
            }
            Timer::after(POLL).await;
        }
    }

    /// For the scan: lets the connect start and waits until its turn is over.
    pub async fn lend(&self, due: Due) {
        self.change(|schedule| schedule.lend(due.0));
        self.wait(|schedule| !schedule.is_current(due.0)).await;
    }

    fn change(&self, change: impl FnOnce(&mut Schedule)) {
        self.0.lock(|state| {
            let state = &mut *state.borrow_mut();
            change(&mut state.schedule);
            state.wakers.wake();
        });
    }

    async fn wait(&self, until: impl Fn(&Schedule) -> bool) {
        poll_fn(|cx| {
            self.0.lock(|state| {
                let state = &mut *state.borrow_mut();
                if until(&state.schedule) {
                    return Poll::Ready(());
                }
                state.wakers.register(cx.waker());
                Poll::Pending
            })
        })
        .await;
    }
}

/// A connect that is due but must not start before the scan has stopped.
#[derive(Debug)]
#[must_use = "the radio stays taken until it is lent"]
pub struct Due(Ticket);

/// A place in the queue for the radio, and then the radio itself. Dropping it gives up either.
#[derive(Debug)]
#[must_use = "dropping it ends the turn"]
pub struct Turn<'r, M: RawMutex> {
    radio: &'r Radio<M>,
    ticket: Ticket,
}

impl<M: RawMutex> Drop for Turn<'_, M> {
    fn drop(&mut self) {
        self.radio
            .change(|schedule| schedule.leave(self.ticket, Instant::now()));
    }
}

#[cfg(test)]
mod tests;
