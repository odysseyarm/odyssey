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
        (any::<bool>(), 0..20_u64).prop_map(|(full, seconds)| Happening::Open { full, seconds }),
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
