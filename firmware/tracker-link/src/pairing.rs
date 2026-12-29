//! The pairing window of a tracker: who asked for it, how long it stays open, and how it ends.

use embassy_time::Instant;
use odyssey_protocol::v1::PairingError;

/// A host's Bluetooth address, which also names its bond.
pub type Address = [u8; 6];

/// The host that asked for the window and learns how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requester {
    /// The one on this USB connection. A later connection doesn't get the result.
    Usb { generation: u32 },
    /// Whichever host has the Bluetooth link then, because opening the window drops the link.
    Ble,
}

/// What asking for a window did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// The tracker has to drop its link and advertise for a new host.
    New,
    /// A window was open already. Only its time starts over.
    Again,
    /// There is no room for another bond.
    Full(End),
}

/// How a window ended, for the host that asked for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub requester: Requester,
    pub result: Result<Address, PairingError>,
    /// Whether a host may be in the middle of pairing. Its link has to go.
    pub drops_link: bool,
}

/// The pairing window.
///
/// It ends once, with whatever happens first, and the last host that asked for it gets that one
/// [`End`]. No new bond may be stored from then on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pairing(State);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Closed,
    Open {
        requester: Requester,
        deadline: Instant,
        /// New hosts can see the tracker.
        visible: bool,
    },
    /// A host ended it, and the requester doesn't know yet.
    Ended(End),
}

impl Pairing {
    #[must_use]
    pub const fn new() -> Self {
        Self(State::Closed)
    }

    /// `requester` asks for a window until `deadline`. `full` says that every bond is in use.
    pub fn open(&mut self, requester: Requester, deadline: Instant, full: bool) -> Opened {
        match &mut self.0 {
            State::Open {
                requester: current,
                deadline: end,
                ..
            } => {
                (*current, *end) = (requester, deadline);
                Opened::Again
            }
            // A host has just paired, which is what this requester wants too.
            State::Ended(end) if end.result.is_ok() => {
                end.requester = requester;
                Opened::Again
            }
            State::Closed | State::Ended(_) if full => {
                self.0 = State::Closed;
                Opened::Full(End {
                    requester,
                    result: Err(PairingError::BondsFull),
                    drops_link: false,
                })
            }
            State::Closed | State::Ended(_) => {
                self.0 = State::Open {
                    requester,
                    deadline,
                    visible: false,
                };
                Opened::New
            }
        }
    }

    /// Whether a new host may pair.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self.0, State::Open { .. })
    }

    /// The tracker advertises that a new host can pair.
    pub fn advertised(&mut self) {
        if let State::Open { visible, .. } = &mut self.0 {
            *visible = true;
        }
    }

    /// Whether a window is open that no host can see yet.
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        matches!(self.0, State::Open { visible: false, .. })
    }

    /// `host` is connected with a stored bond. Returns whether that ended the window.
    pub fn paired(&mut self, host: Address) -> bool {
        self.end_by_host(Ok(host))
    }

    /// The bond of a host that paired had no room. The caller drops its link.
    pub fn no_room(&mut self) {
        self.end_by_host(Err(PairingError::BondsFull));
    }

    fn end_by_host(&mut self, result: Result<Address, PairingError>) -> bool {
        let State::Open { requester, .. } = self.0 else {
            return false;
        };
        self.0 = State::Ended(End {
            requester,
            result,
            drops_link: false,
        });
        true
    }

    /// `asker` cancels the window, and learns so itself if there is none. If a host was faster, that
    /// is still the result.
    pub fn cancel(&mut self, asker: Requester) -> End {
        let (requester, drops_link) = match core::mem::take(&mut self.0) {
            State::Ended(end) => return end,
            State::Open { requester, .. } => (requester, true),
            State::Closed => (asker, false),
        };
        End {
            requester,
            result: Err(PairingError::Cancelled),
            drops_link,
        }
    }

    /// How the window has ended by `now`, once. Ask again after every change and at
    /// [`Self::deadline`].
    pub fn poll_end(&mut self, now: Instant) -> Option<End> {
        let end = match self.0 {
            State::Ended(end) => end,
            State::Open {
                requester,
                deadline,
                ..
            } if now >= deadline => End {
                requester,
                result: Err(PairingError::Timeout),
                drops_link: true,
            },
            State::Open { .. } | State::Closed => return None,
        };
        self.0 = State::Closed;
        Some(end)
    }

    /// When the window ends by itself.
    #[must_use]
    pub const fn deadline(&self) -> Option<Instant> {
        match self.0 {
            State::Open { deadline, .. } => Some(deadline),
            State::Closed | State::Ended(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use embassy_time::Duration;
    use proptest::prelude::*;

    use super::*;

    const HOST: Address = [1; 6];
    const DESKTOP: Requester = Requester::Usb { generation: 1 };
    const DEADLINE: Instant = Instant::from_secs(30);
    const BEFORE: Instant = Instant::from_millis(29_999);

    fn open() -> Pairing {
        let mut pairing = Pairing::new();
        assert_eq!(pairing.open(DESKTOP, DEADLINE, false), Opened::New);
        pairing
    }

    fn end(result: Result<Address, PairingError>, drops_link: bool) -> End {
        End {
            requester: DESKTOP,
            result,
            drops_link,
        }
    }

    #[test]
    fn a_host_that_pairs_ends_the_window_and_keeps_its_link() {
        let mut pairing = open();
        assert!(pairing.paired(HOST));
        assert!(!pairing.is_open());
        assert_eq!(pairing.poll_end(BEFORE), Some(end(Ok(HOST), false)));
        assert_eq!(pairing.poll_end(BEFORE), None);
        assert!(!pairing.paired(HOST), "it was over");
    }

    #[test]
    fn a_window_ends_at_its_deadline_and_not_before() {
        let mut pairing = open();
        assert_eq!(pairing.poll_end(BEFORE), None);
        assert_eq!(pairing.deadline(), Some(DEADLINE));
        let timeout = end(Err(PairingError::Timeout), true);
        assert_eq!(pairing.poll_end(DEADLINE), Some(timeout));
        assert!(!pairing.is_open());
    }

    #[test]
    fn asking_again_only_restarts_the_time() {
        let mut pairing = open();
        pairing.advertised();
        let later = DEADLINE + Duration::from_secs(10);
        assert_eq!(pairing.open(Requester::Ble, later, true), Opened::Again);
        assert!(!pairing.is_hidden());
        assert_eq!(pairing.poll_end(DEADLINE), None);
        let timeout = pairing.poll_end(later).expect("it is over");
        assert_eq!(timeout.requester, Requester::Ble);
    }

    /// The bond is stored then, so the host must not learn that it was cancelled or took too long.
    #[test]
    fn a_host_that_was_faster_than_a_cancel_or_the_deadline_is_paired() {
        let mut pairing = open();
        pairing.paired(HOST);
        assert_eq!(pairing.cancel(DESKTOP), end(Ok(HOST), false));
        assert_eq!(pairing, Pairing::new());

        let mut pairing = open();
        pairing.paired(HOST);
        assert_eq!(pairing.poll_end(DEADLINE), Some(end(Ok(HOST), false)));
    }

    #[test]
    fn a_cancel_is_answered_without_a_window() {
        let mut pairing = Pairing::new();
        let cancelled = end(Err(PairingError::Cancelled), false);
        assert_eq!(pairing.cancel(DESKTOP), cancelled);
        assert_eq!(pairing.poll_end(DEADLINE), None);
    }

    #[test]
    fn a_cancel_goes_to_the_host_that_asked_for_the_window() {
        let mut pairing = open();
        let cancelled = end(Err(PairingError::Cancelled), true);
        assert_eq!(pairing.cancel(Requester::Ble), cancelled);
    }

    #[test]
    fn no_window_opens_without_room_for_a_bond() {
        let mut pairing = Pairing::new();
        let full = end(Err(PairingError::BondsFull), false);
        assert_eq!(pairing.open(DESKTOP, DEADLINE, true), Opened::Full(full));
        assert!(!pairing.is_open() && !pairing.is_hidden());
        assert_eq!(pairing.poll_end(DEADLINE), None);
    }

    #[test]
    fn a_window_is_hidden_until_the_tracker_advertises() {
        let mut pairing = open();
        assert!(pairing.is_hidden());
        pairing.advertised();
        assert!(!pairing.is_hidden());
    }

    #[test]
    fn having_no_room_is_reported_once() {
        let mut pairing = open();
        pairing.no_room();
        let full = end(Err(PairingError::BondsFull), false);
        assert_eq!(pairing.open(DESKTOP, DEADLINE, true), Opened::Full(full));
        assert_eq!(pairing.poll_end(BEFORE), None);
    }

    /// Someone can remove a bond right after a host had no room.
    #[test]
    fn a_window_opens_again_after_there_was_no_room() {
        let mut pairing = open();
        pairing.no_room();
        assert_eq!(pairing.open(DESKTOP, DEADLINE, false), Opened::New);
        assert_eq!(pairing.poll_end(BEFORE), None);
    }

    #[derive(Clone, Copy, Debug)]
    enum Happening {
        Open {
            full: bool,
            seconds: u64,
        },
        Cancel,
        Advertised,
        Paired,
        NoRoom,
        Wait {
            seconds: u64,
        },
        /// Device control looks for an end.
        Look,
    }

    fn happening() -> impl Strategy<Value = Happening> {
        prop_oneof![
            (any::<bool>(), 0..20_u64)
                .prop_map(|(full, seconds)| Happening::Open { full, seconds }),
            Just(Happening::Cancel),
            Just(Happening::Advertised),
            Just(Happening::Paired),
            Just(Happening::NoRoom),
            (0..20_u64).prop_map(|seconds| Happening::Wait { seconds }),
            Just(Happening::Look),
        ]
    }

    proptest! {
        /// A host that paired in an open window is reported as paired, nothing ends without an open
        /// window or somebody who asked, and a window never outlasts its deadline.
        #[test]
        fn a_window_ends_once_with_what_happened_first(
            happenings in prop::collection::vec(happening(), 1..40),
        ) {
            let mut pairing = Pairing::new();
            let mut now = Instant::from_secs(0);
            // What an open window should end with, and when.
            let mut deadline = None;
            let mut by_host = None;
            for happening in happenings {
                match happening {
                    Happening::Open { full, seconds } => {
                        let until = now + Duration::from_secs(seconds);
                        let paired = matches!(by_host, Some(Ok(_)));
                        let opened = pairing.open(DESKTOP, until, full);
                        if deadline.is_some() || paired {
                            prop_assert_eq!(opened, Opened::Again);
                        } else if full {
                            prop_assert_eq!(
                                opened,
                                Opened::Full(end(Err(PairingError::BondsFull), false))
                            );
                        } else {
                            prop_assert_eq!(opened, Opened::New);
                            prop_assert!(pairing.is_hidden());
                        }
                        if !paired {
                            by_host = None;
                            deadline = (deadline.is_some() || !full).then_some(until);
                        }
                    }
                    Happening::Cancel => {
                        let expected = match by_host.take() {
                            Some(result) => end(result, false),
                            None => end(Err(PairingError::Cancelled), deadline.is_some()),
                        };
                        prop_assert_eq!(pairing.cancel(DESKTOP), expected);
                        deadline = None;
                    }
                    Happening::Advertised => {
                        pairing.advertised();
                        prop_assert!(!pairing.is_hidden());
                    }
                    Happening::Paired => {
                        prop_assert_eq!(pairing.paired(HOST), deadline.is_some());
                        if deadline.take().is_some() {
                            by_host = Some(Ok(HOST));
                        }
                    }
                    Happening::NoRoom => {
                        pairing.no_room();
                        if deadline.take().is_some() {
                            by_host = Some(Err(PairingError::BondsFull));
                        }
                    }
                    Happening::Wait { seconds } => now += Duration::from_secs(seconds),
                    Happening::Look => {
                        let expected = match by_host.take() {
                            Some(result) => Some(end(result, false)),
                            None => deadline
                                .take_if(|deadline| *deadline <= now)
                                .map(|_| end(Err(PairingError::Timeout), true)),
                        };
                        prop_assert_eq!(pairing.poll_end(now), expected);
                    }
                }
                prop_assert_eq!(pairing.is_open(), deadline.is_some());
                prop_assert_eq!(pairing.deadline(), deadline);
            }
        }
    }
}
