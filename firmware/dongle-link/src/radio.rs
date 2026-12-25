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
/// it for long leave the scan a window before the next one. Otherwise a few trackers that are
/// off would take turns without a gap, and the dongle would never find anything else.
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
mod tests {
    extern crate std;

    use core::cell::Cell;
    use std::vec::Vec as StdVec;

    use embassy_futures::block_on;
    use embassy_futures::select::{Either, select};
    use embassy_sync::blocking_mutex::raw::NoopRawMutex;
    use embassy_time::with_timeout;

    use super::*;

    /// How long a connect to a device that is off holds the radio, and a tracker's pause after
    /// it, as in dongle-fw.
    const TIMEOUT: Duration = Duration::from_secs(10);
    const BACKOFF: Duration = Duration::from_secs(5);

    /// A task that connects over and over.
    struct Device {
        urgent: bool,
        attempt: Duration,
        pause: Duration,
        ticket: Option<Ticket>,
        /// When it joins the queue again.
        joins: Instant,
        /// When each attempt started.
        turns: StdVec<Instant>,
    }

    impl Device {
        fn new(urgent: bool, attempt: Duration, pause: Duration) -> Self {
            Self {
                urgent,
                attempt,
                pause,
                ticket: None,
                joins: Instant::MIN,
                turns: StdVec::new(),
            }
        }

        fn absent_tracker() -> Self {
            Self::new(false, TIMEOUT, BACKOFF)
        }
    }

    /// Runs the devices against the schedule and returns when each full scan window ended.
    fn simulate(devices: &mut [Device], duration: Duration) -> StdVec<Instant> {
        let mut schedule = Schedule::new();
        let mut now = Instant::MIN;
        let mut scanning_since = now;
        let mut windows = StdVec::new();
        while now < Instant::MIN + duration {
            for device in &mut *devices {
                if let Some(ticket) = device.ticket {
                    let started = device.turns.last();
                    if schedule.is_current(ticket)
                        && started.is_some_and(|&start| now >= start + device.attempt)
                    {
                        schedule.leave(ticket, now);
                        scanning_since = now;
                        device.ticket = None;
                        device.joins = now + device.pause;
                    }
                }
                if device.ticket.is_none() && now >= device.joins {
                    device.ticket = Some(schedule.join(device.urgent));
                }
            }
            if schedule.current.is_none() && now == scanning_since + SCAN_WINDOW {
                windows.push(now);
            }
            if let Some(ticket) = schedule.next(now) {
                let device = devices.iter_mut().find(|d| d.ticket == Some(ticket));
                device.unwrap().turns.push(now);
            }
            now += POLL;
        }
        windows
    }

    /// The longest time without any of `times` in a run of `duration`.
    fn longest_gap(times: &[Instant], duration: Duration) -> Duration {
        let mut last = Instant::MIN;
        let mut longest = Duration::MIN;
        for &time in times.iter().chain([&(Instant::MIN + duration)]) {
            longest = longest.max(time - last);
            last = time;
        }
        longest
    }

    const HOUR: Duration = Duration::from_secs(3600);

    #[test]
    fn trackers_that_are_off_leave_time_to_scan() {
        for count in 1..=3 {
            let mut trackers: StdVec<_> = (0..count).map(|_| Device::absent_tracker()).collect();
            let windows = simulate(&mut trackers, HOUR);
            // One attempt and one window, and at the start the attempt comes first.
            assert!(
                longest_gap(&windows, HOUR) <= Duration::from_secs(15),
                "{count}"
            );
            for tracker in &trackers {
                assert!(longest_gap(&tracker.turns, HOUR) <= Duration::from_secs(37));
            }
        }
    }

    #[test]
    fn an_urgent_connect_waits_for_one_attempt_at_most() {
        // It arrives at every moment of the trackers' cycle.
        for offset in 0..36 {
            let mut devices = [
                Device::absent_tracker(),
                Device::absent_tracker(),
                Device::absent_tracker(),
                Device::new(true, Duration::from_millis(500), HOUR),
            ];
            let arrives = Instant::from_secs(60 + offset);
            devices[3].joins = arrives;
            simulate(&mut devices, Duration::from_secs(120));
            let waited = devices[3].turns[0] - arrives;
            assert!(waited <= TIMEOUT, "at {offset}: {} ms", waited.as_millis());
        }
    }

    #[test]
    fn accessories_that_are_off_lock_nothing_out() {
        let mut devices = [
            Device::new(true, TIMEOUT, Duration::MIN),
            Device::new(true, TIMEOUT, Duration::MIN),
            Device::new(true, TIMEOUT, Duration::MIN),
            Device::absent_tracker(),
            Device::absent_tracker(),
            Device::absent_tracker(),
        ];
        let windows = simulate(&mut devices, HOUR);
        assert!(longest_gap(&windows, HOUR) <= Duration::from_secs(45));
        for device in &devices {
            assert!(longest_gap(&device.turns, HOUR) <= Duration::from_secs(150));
        }

        // Without a tracker the scan still gets its window.
        let mut devices = [
            Device::new(true, TIMEOUT, Duration::MIN),
            Device::new(true, TIMEOUT, Duration::MIN),
        ];
        let windows = simulate(&mut devices, HOUR);
        assert!(longest_gap(&windows, HOUR) <= Duration::from_secs(45));
    }

    #[test]
    fn trackers_that_answer_connect_without_a_pause() {
        let answer = Duration::from_millis(400);
        let mut trackers = [
            Device::new(false, answer, HOUR),
            Device::new(false, answer, HOUR),
            Device::new(false, answer, HOUR),
        ];
        simulate(&mut trackers, Duration::from_secs(10));
        let last = trackers.iter().map(|t| t.turns[0]).max().unwrap();
        assert!(last <= Instant::MIN + answer * 2 + POLL);
    }

    #[test]
    fn a_connect_that_gives_up_frees_the_radio() {
        let now = Instant::from_secs(100);
        for (picked, lent) in [(false, false), (true, false), (true, true)] {
            let mut schedule = Schedule::new();
            let gone = schedule.join(false);
            if picked {
                assert_eq!(schedule.next(now), Some(gone));
                assert!(!schedule.may_connect(gone));
            }
            if lent {
                schedule.lend(gone);
                assert!(schedule.may_connect(gone));
            }
            let next = schedule.join(false);
            schedule.leave(gone, now);
            assert!(!schedule.is_current(gone));
            // The scan task may still lend the turn that is gone. Nobody else gets it.
            schedule.lend(gone);
            assert_eq!(schedule.next(now), Some(next));
            assert!(!schedule.may_connect(next));
            schedule.lend(next);
            assert!(schedule.may_connect(next));
        }
    }

    #[test]
    fn dropping_a_turn_at_any_stage_passes_the_radio_on() {
        let radio = Radio::<NoopRawMutex>::new();
        let scanning = Cell::new(true);
        let scan = async {
            loop {
                scanning.set(true);
                let due = radio.next().await;
                Timer::after(Duration::from_millis(5)).await;
                scanning.set(false);
                radio.lend(due).await;
            }
        };
        let connects = async {
            let held = radio.turn(false).await;
            assert!(!scanning.get());
            // One gives up in the queue, while another holds the radio.
            assert!(with_timeout(POLL, radio.turn(true)).await.is_err());
            assert!(!scanning.get());
            drop(held);

            // One gives up at every moment up to its turn, also while the scan is stopping.
            for millis in 0..40 {
                let wait = Duration::from_millis(millis);
                let _ = with_timeout(wait, radio.turn(false)).await;
                let turn = radio.turn(false).await;
                assert!(!scanning.get(), "after {millis} ms");
                drop(turn);
            }
        };
        let run = with_timeout(Duration::from_secs(20), select(scan, connects));
        assert!(matches!(block_on(run), Ok(Either::Second(()))));
    }
}
