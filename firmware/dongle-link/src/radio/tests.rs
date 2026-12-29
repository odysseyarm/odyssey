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
fn a_tracker_that_is_off_leaves_time_to_scan() {
    let mut tracker = [Device::absent_tracker()];
    let windows = simulate(&mut tracker, HOUR);
    // One attempt and one window, and at the start the attempt comes first.
    assert!(longest_gap(&windows, HOUR) <= Duration::from_secs(15));
    assert!(longest_gap(&tracker[0].turns, HOUR) <= Duration::from_secs(16));
}

#[test]
fn an_urgent_connect_waits_for_one_attempt_at_most() {
    // It arrives at every moment of the tracker's cycle.
    for offset in 0..16 {
        let mut devices = [
            Device::absent_tracker(),
            Device::new(true, Duration::from_millis(500), HOUR),
        ];
        let arrives = Instant::from_secs(60 + offset);
        devices[1].joins = arrives;
        simulate(&mut devices, Duration::from_secs(120));
        let waited = devices[1].turns[0] - arrives;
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
    ];
    assert_eq!(devices.len(), TOTAL_CAPACITY);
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
fn devices_that_answer_connect_without_a_pause() {
    let answer = Duration::from_millis(400);
    let mut devices = [
        Device::new(false, answer, HOUR),
        Device::new(true, answer, HOUR),
        Device::new(true, answer, HOUR),
        Device::new(true, answer, HOUR),
    ];
    simulate(&mut devices, Duration::from_secs(10));
    let last = devices.iter().map(|device| device.turns[0]).max().unwrap();
    assert!(last <= Instant::MIN + answer * 3 + POLL);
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
