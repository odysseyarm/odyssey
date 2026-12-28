//! When a tracker that somebody forgot to turn off does it by itself.

use core::sync::atomic::{AtomicBool, Ordering};

use embassy_time::{Duration, Instant};

/// How long a tracker stays on without being used.
///
/// Comparable devices take 10 to 15 minutes. This is the longest of them, because somebody who comes
/// back has to press the button of a tracker that is off.
pub const UNUSED_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Raised whenever a message from the host arrives over Bluetooth or a report leaves for it.
static HOST_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Notes that the host on Bluetooth asked for something or got a report.
pub(crate) fn host_active() {
    HOST_ACTIVE.store(true, Ordering::Relaxed);
}

/// What keeps a tracker on. A link alone does not: a dongle keeps one when nobody plays.
#[derive(Clone, Copy, Debug, Default)]
pub struct Uses {
    /// The cable is in. Image capture and everything else over USB needs it.
    usb_power: bool,
    /// Since the last look, a host on Bluetooth got reports from a stream that it has on, or asked
    /// for something. An update over the air is a row of such requests.
    host: bool,
    /// The tracker waits for a host to pair with it.
    pairing: bool,
}

impl Uses {
    /// What the tracker is used for now, and has been since the last look.
    pub fn look(usb_power: bool) -> Self {
        Self {
            usb_power,
            host: HOST_ACTIVE.swap(false, Ordering::Relaxed),
            pairing: crate::peripheral::is_pairing_active(),
        }
    }
}

/// When a tracker was last used.
#[derive(Clone, Copy, Debug)]
pub struct LastUse(Instant);

impl LastUse {
    /// Somebody has just turned the tracker on.
    pub const fn new(now: Instant) -> Self {
        Self(now)
    }

    /// Takes in what the tracker is used for at `now`, and says whether it may turn off.
    pub fn may_turn_off(&mut self, now: Instant, uses: Uses) -> bool {
        let Uses {
            usb_power,
            host,
            pairing,
        } = uses;
        if usb_power || host || pairing {
            self.0 = now;
        }
        now.duration_since(self.0) >= UNUSED_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use embassy_time::{Duration, Instant};

    use super::{LastUse, UNUSED_LIMIT, Uses};

    const TICK: Duration = Duration::from_secs(1);

    const UNUSED: Uses = Uses {
        usb_power: false,
        host: false,
        pairing: false,
    };

    /// A tracker that was turned on at `now`, and looks at itself every [`TICK`].
    struct Tracker {
        now: Instant,
        last_use: LastUse,
    }

    impl Tracker {
        fn turned_on() -> Self {
            let now = Instant::from_secs(3);
            let last_use = LastUse::new(now);
            Self { now, last_use }
        }

        /// How long it stays on if it is used like this for `time`, or `None` for all of it.
        fn turns_off_after(&mut self, time: Duration, uses: Uses) -> Option<Duration> {
            let start = self.now;
            while self.now - start < time {
                self.now += TICK;
                if self.last_use.may_turn_off(self.now, uses) {
                    return Some(self.now - start);
                }
            }
            None
        }
    }

    #[test]
    fn a_forgotten_tracker_turns_off() {
        // Nobody came, or the computer it is paired with is asleep.
        let mut tracker = Tracker::turned_on();
        let day = Duration::from_secs(24 * 60 * 60);
        assert_eq!(tracker.turns_off_after(day, UNUSED), Some(UNUSED_LIMIT));
    }

    #[test]
    fn every_use_keeps_it_on_and_starts_the_time_again() {
        let day = Duration::from_secs(24 * 60 * 60);
        for uses in [
            Uses {
                usb_power: true,
                ..UNUSED
            },
            Uses {
                host: true,
                ..UNUSED
            },
            Uses {
                pairing: true,
                ..UNUSED
            },
        ] {
            let mut tracker = Tracker::turned_on();
            assert_eq!(tracker.turns_off_after(UNUSED_LIMIT - TICK, UNUSED), None);
            assert_eq!(tracker.turns_off_after(day, uses), None, "{uses:?}");
            assert_eq!(tracker.turns_off_after(day, UNUSED), Some(UNUSED_LIMIT));
        }
    }

    #[test]
    fn an_update_with_pauses_between_its_requests_keeps_it_on() {
        let mut tracker = Tracker::turned_on();
        let request = Uses {
            host: true,
            ..UNUSED
        };
        for _ in 0..100 {
            assert_eq!(tracker.turns_off_after(TICK, request), None);
            assert_eq!(tracker.turns_off_after(UNUSED_LIMIT - TICK, UNUSED), None);
        }
    }
}
