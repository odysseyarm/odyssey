//! When a tracker that somebody forgot to turn off does it by itself.

use core::sync::atomic::{AtomicBool, Ordering};

use embassy_time::{Duration, Instant};
use odyssey_protocol::v1::{HostMsg, Request};

/// How long a tracker stays on without being used.
///
/// Comparable devices take 10 to 15 minutes. This is the longest of them, because somebody who comes
/// back has to press the button of a tracker that is off.
pub const UNUSED_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Faster than this, in radians a second, somebody has the tracker in their hands: 5 degrees a
/// second. One that lies still measures up to about 1, because the motion sensors are never quite
/// at zero.
const TURNING: f32 = 5.0 * core::f32::consts::PI / 180.0;

/// What happened since the last look.
#[derive(Debug)]
struct Activity {
    asked: AtomicBool,
    reported: AtomicBool,
    measured: AtomicBool,
    turned: AtomicBool,
}

static ACTIVITY: Activity = Activity::new();

impl Activity {
    const fn new() -> Self {
        Self {
            asked: AtomicBool::new(false),
            reported: AtomicBool::new(false),
            measured: AtomicBool::new(false),
            turned: AtomicBool::new(false),
        }
    }

    fn asked(&self, request: &Request) {
        if !matches!(request, Request::MarkerHint(_)) {
            self.asked.store(true, Ordering::Relaxed);
        }
    }

    fn reported(&self) {
        self.reported.store(true, Ordering::Relaxed);
    }

    fn measured(&self, rate: f32) {
        self.measured.store(true, Ordering::Relaxed);
        if rate > TURNING {
            self.turned.store(true, Ordering::Relaxed);
        }
    }

    fn look(&self, usb_power: bool, pairing: bool) -> Uses {
        let take = |note: &AtomicBool| note.swap(false, Ordering::Relaxed);
        // Without a motion sensor that works, any report counts.
        let moved = take(&self.turned) | !take(&self.measured);
        Uses {
            usb_power,
            asked: take(&self.asked),
            aimed: take(&self.reported) && moved,
            pairing,
        }
    }
}

/// Notes that the host on Bluetooth asked for something.
///
/// A hint about where the markers are doesn't count. The hub sends those by itself for as long as
/// the tracker sees a screen.
pub(crate) fn asked(message: &HostMsg) {
    let HostMsg::Request { body, .. } = message;
    ACTIVITY.asked(body);
}

/// Notes that a report left for the host on Bluetooth.
pub(crate) fn reported() {
    ACTIVITY.reported();
}

/// Notes how fast the tracker turns, in radians a second. For every sample of the motion sensor.
pub fn measured(rate: f32) {
    ACTIVITY.measured(rate);
}

/// What keeps a tracker on. A link alone does not: a dongle keeps one when nobody plays.
#[derive(Clone, Copy, Debug, Default)]
pub struct Uses {
    /// The cable is in. Image capture and everything else over USB needs it.
    usb_power: bool,
    /// Since the last look, a host on Bluetooth asked for something. An update over the air is a
    /// row of such requests.
    asked: bool,
    /// Since the last look, a host on Bluetooth got reports while somebody moved the tracker.
    /// Reports alone don't count: Odyssey has the streams on for as long as it is open.
    aimed: bool,
    /// The tracker waits for a host to pair with it.
    pairing: bool,
}

impl Uses {
    /// What the tracker is used for now, and has been since the last look.
    pub fn look(usb_power: bool) -> Self {
        ACTIVITY.look(usb_power, crate::peripheral::is_pairing_active())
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
            asked,
            aimed,
            pairing,
        } = uses;
        if usb_power || asked || aimed || pairing {
            self.0 = now;
        }
        now.duration_since(self.0) >= UNUSED_LIMIT
    }
}

#[cfg(test)]
mod tests {
    use embassy_time::{Duration, Instant};
    use odyssey_protocol::marker_hint::MarkerHint;
    use odyssey_protocol::v1::Request;
    use proptest::prelude::*;

    use super::{Activity, LastUse, TURNING, UNUSED_LIMIT, Uses};

    const TICK: Duration = Duration::from_secs(1);

    const UNUSED: Uses = Uses {
        usb_power: false,
        asked: false,
        aimed: false,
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
                asked: true,
                ..UNUSED
            },
            Uses {
                aimed: true,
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
            asked: true,
            ..UNUSED
        };
        for _ in 0..100 {
            assert_eq!(tracker.turns_off_after(TICK, request), None);
            assert_eq!(tracker.turns_off_after(UNUSED_LIMIT - TICK, UNUSED), None);
        }
    }

    const LYING: f32 = TURNING / 5.0;
    const AIMING: f32 = TURNING * 2.0;

    fn hint() -> Request {
        Request::MarkerHint(MarkerHint {
            points: Default::default(),
            len: 0,
            brightness: 0,
        })
    }

    #[test]
    fn a_tracker_that_lies_still_turns_off_although_odyssey_listens() {
        let activity = Activity::new();
        let mut tracker = Tracker::turned_on();
        let day = 24 * 60 * 60;
        let on_for = (1..=day).find(|_| {
            activity.measured(LYING);
            activity.asked(&hint());
            activity.reported();
            let uses = activity.look(false, false);
            tracker.turns_off_after(TICK, uses).is_some()
        });
        assert_eq!(on_for, Some(UNUSED_LIMIT.as_secs()));
    }

    #[test]
    fn a_tracker_in_somebody_s_hands_is_used_only_if_a_host_listens() {
        let activity = Activity::new();
        activity.measured(AIMING);
        activity.measured(LYING);
        activity.reported();
        assert!(activity.look(false, false).aimed);
        // Carried around while Odyssey is closed.
        activity.measured(AIMING);
        assert!(!activity.look(false, false).aimed);
        // That it was moved before doesn't count for a later report.
        activity.measured(LYING);
        activity.reported();
        assert!(!activity.look(false, false).aimed);
    }

    #[test]
    fn a_tracker_without_a_motion_sensor_is_used_while_a_host_listens() {
        let activity = Activity::new();
        activity.reported();
        assert!(activity.look(false, false).aimed);
    }

    #[test]
    fn a_request_counts_but_a_hint_does_not() {
        let activity = Activity::new();
        activity.asked(&hint());
        assert!(!activity.look(false, false).asked);
        activity.asked(&Request::ListBonds);
        activity.asked(&hint());
        assert!(activity.look(false, false).asked);
        assert!(!activity.look(false, false).asked);
    }

    #[derive(Clone, Copy, Debug)]
    enum Event {
        Hint,
        Request,
        Report,
        Sample(f32),
    }

    fn event() -> impl Strategy<Value = Event> {
        prop_oneof![
            Just(Event::Hint),
            Just(Event::Request),
            Just(Event::Report),
            (0.0..TURNING * 3.0).prop_map(Event::Sample),
        ]
    }

    proptest! {
        /// A look depends on what happened since the last one, in any order, and on nothing
        /// before.
        #[test]
        fn a_look_takes_in_everything_since_the_last_one(
            before in prop::collection::vec(event(), 0..8),
            events in prop::collection::vec(event(), 0..8),
        ) {
            let activity = Activity::new();
            let note = |events: &[Event]| {
                for event in events {
                    match *event {
                        Event::Hint => activity.asked(&hint()),
                        Event::Request => activity.asked(&Request::ListBonds),
                        Event::Report => activity.reported(),
                        Event::Sample(rate) => activity.measured(rate),
                    }
                }
            };
            note(&before);
            activity.look(false, false);
            note(&events);
            let uses = activity.look(false, false);

            let any = |wanted: fn(&Event) -> bool| events.iter().any(wanted);
            let still = any(|event| matches!(event, Event::Sample(_)))
                && !any(|event| matches!(event, Event::Sample(rate) if *rate > TURNING));
            prop_assert_eq!(uses.asked, any(|event| matches!(event, Event::Request)));
            prop_assert_eq!(uses.aimed, any(|event| matches!(event, Event::Report)) && !still);
        }
    }
}
