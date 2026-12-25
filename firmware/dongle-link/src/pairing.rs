use embassy_time::Instant;
use heapless::Vec;
use odyssey_protocol::v1::{MAX_DEVICES, PairingError};

/// A tracker's Bluetooth address, which also names its bond.
pub type Address = [u8; 6];

/// The pairing the host asked for.
///
/// It looks for a tracker in pairing mode, connects to the first one it finds, and stores the
/// bond. It ends in exactly one result for the host, and only a stored bond leaves anything
/// behind. A pairing that a new one replaces gets no result, because the host would take it for
/// the new one's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pairing(State);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Closed,
    Searching {
        deadline: Instant,
    },
    /// The connection task retries `tracker` until the deadline.
    Connecting {
        tracker: Address,
        deadline: Instant,
    },
    /// The link is encrypted and the bond is on its way to flash, too late to cancel.
    Saving {
        tracker: Address,
    },
}

impl Pairing {
    #[must_use]
    pub const fn new() -> Self {
        Self(State::Closed)
    }

    /// Starts searching until `deadline`. Replaces a pairing that is still open.
    pub fn open(&mut self, deadline: Instant) {
        self.0 = State::Searching { deadline };
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.0 != State::Closed
    }

    #[must_use]
    pub fn is_searching(&self) -> bool {
        matches!(self.0, State::Searching { .. })
    }

    /// Picks `tracker`, seen in pairing mode. Returns `false` unless a search was waiting for it.
    pub fn found(&mut self, tracker: Address) -> bool {
        let State::Searching { deadline } = self.0 else {
            return false;
        };
        self.0 = State::Connecting { tracker, deadline };
        true
    }

    /// The tracker being paired.
    #[must_use]
    pub fn tracker(&self) -> Option<Address> {
        match self.0 {
            State::Connecting { tracker, .. } | State::Saving { tracker } => Some(tracker),
            State::Closed | State::Searching { .. } => None,
        }
    }

    /// Adds the tracker being paired to the `bonded` ones, which together are all the dongle
    /// connects to.
    ///
    /// # Errors
    ///
    /// Ends the pairing with [`PairingError::BondsFull`] if every bond belongs to another tracker.
    pub fn add_target(
        &mut self,
        bonded: &mut Vec<Address, MAX_DEVICES>,
    ) -> Result<(), PairingError> {
        let Some(tracker) = self.tracker() else {
            return Ok(());
        };
        if bonded.contains(&tracker) || bonded.push(tracker).is_ok() {
            return Ok(());
        }
        // While saving, storing the bond fails on its own and reports it.
        if matches!(self.0, State::Saving { .. }) {
            return Ok(());
        }
        self.0 = State::Closed;
        Err(PairingError::BondsFull)
    }

    /// Notes that the link to `tracker` is encrypted. Returns whether it is the one being paired.
    /// If so, [`Self::saved`] has to follow with the outcome.
    pub fn secured(&mut self, tracker: Address) -> bool {
        if self.tracker() != Some(tracker) {
            return false;
        }
        self.0 = State::Saving { tracker };
        true
    }

    /// Ends the pairing of `tracker` once its bond is stored or refused. Returns `false` if a new
    /// pairing has replaced it, and then the host gets no result.
    pub fn saved(&mut self, tracker: Address) -> bool {
        let ended = self.0 == State::Saving { tracker };
        if ended {
            self.0 = State::Closed;
        }
        ended
    }

    /// Ends the pairing because the host asked to. Returns the result to report, or `None` if
    /// there is nothing to cancel.
    pub fn cancel(&mut self) -> Option<PairingError> {
        self.abandon().then_some(PairingError::Cancelled)
    }

    /// Ends the pairing if its deadline has passed. Returns the result to report.
    pub fn expire(&mut self, now: Instant) -> Option<PairingError> {
        let (State::Searching { deadline } | State::Connecting { deadline, .. }) = self.0 else {
            return None;
        };
        (now >= deadline && self.abandon()).then_some(PairingError::Timeout)
    }

    fn abandon(&mut self) -> bool {
        let open = matches!(self.0, State::Searching { .. } | State::Connecting { .. });
        if open {
            self.0 = State::Closed;
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Address = [1; 6];
    const B: Address = [2; 6];
    const DEADLINE: Instant = Instant::from_secs(30);
    const BEFORE: Instant = Instant::from_secs(29);

    fn searching() -> Pairing {
        let mut pairing = Pairing::new();
        pairing.open(DEADLINE);
        pairing
    }

    fn connecting(tracker: Address) -> Pairing {
        let mut pairing = searching();
        assert!(pairing.found(tracker));
        pairing
    }

    fn targets(
        pairing: &mut Pairing,
        bonded: &[Address],
    ) -> (Vec<Address, MAX_DEVICES>, Result<(), PairingError>) {
        let mut targets = Vec::from_slice(bonded).unwrap();
        let result = pairing.add_target(&mut targets);
        (targets, result)
    }

    #[test]
    fn a_new_tracker_never_takes_the_place_of_a_paired_one() {
        let bonded = [[11; 6], [12; 6], [13; 6]];
        let mut pairing = connecting(A);
        let (connect_to, result) = targets(&mut pairing, &bonded);
        assert_eq!(result, Err(PairingError::BondsFull));
        assert_eq!(connect_to, bonded);
        assert!(!pairing.is_open());
        // The next look at the targets is clean.
        assert_eq!(targets(&mut pairing, &bonded).1, Ok(()));
    }

    #[test]
    fn a_full_dongle_pairs_a_tracker_it_already_knows() {
        let bonded = [A, [12; 6], [13; 6]];
        let mut pairing = connecting(A);
        let (connect_to, result) = targets(&mut pairing, &bonded);
        assert_eq!(result, Ok(()));
        assert_eq!(connect_to, bonded);
        assert!(pairing.secured(A));
        assert!(pairing.saved(A));
    }

    #[test]
    fn a_tracker_that_never_connects_times_out_and_is_forgotten() {
        let mut pairing = connecting(A);
        assert_eq!(targets(&mut pairing, &[B]).0, [B, A]);
        assert_eq!(pairing.expire(BEFORE), None);
        assert_eq!(targets(&mut pairing, &[B]).0, [B, A]);
        assert_eq!(pairing.expire(DEADLINE), Some(PairingError::Timeout));
        assert_eq!(targets(&mut pairing, &[B]).0, [B]);
        assert_eq!(pairing.expire(DEADLINE), None);
    }

    #[test]
    fn cancelling_while_connecting_reports_it_and_forgets_the_tracker() {
        let mut pairing = connecting(A);
        assert_eq!(pairing.cancel(), Some(PairingError::Cancelled));
        assert!(targets(&mut pairing, &[]).0.is_empty());
        assert_eq!(pairing.cancel(), None);
        // The tracker was done a moment too late. Its bond must not be stored.
        assert!(!pairing.secured(A));
    }

    #[test]
    fn a_bond_on_its_way_to_flash_can_not_be_cancelled_or_time_out() {
        let mut pairing = connecting(A);
        assert!(pairing.secured(A));
        assert_eq!(pairing.cancel(), None);
        assert_eq!(pairing.expire(DEADLINE), None);
        assert_eq!(targets(&mut pairing, &[]).0, [A]);
        assert!(pairing.saved(A));
        assert!(!pairing.is_open());
    }

    #[test]
    fn only_the_tracker_being_paired_ends_the_pairing() {
        let mut pairing = connecting(A);
        assert!(!pairing.found(B));
        assert!(!pairing.secured(B));
        assert!(!pairing.saved(B));
        assert_eq!(pairing.tracker(), Some(A));
    }

    #[test]
    fn a_replaced_pairing_reports_nothing() {
        let mut pairing = connecting(A);
        assert!(pairing.secured(A));
        pairing.open(DEADLINE);
        assert!(!pairing.saved(A));
        assert!(pairing.is_searching());
    }

    /// Runs every order of events up to `depth` and checks that a pairing reports one result.
    #[test]
    fn every_order_of_events_gives_one_result() {
        fn step(event: u8, pairing: &mut Pairing, bonded: &mut Vec<Address, MAX_DEVICES>) -> u32 {
            let reported = match event {
                0 => {
                    pairing.found(A);
                    false
                }
                1 => pairing.add_target(&mut bonded.clone()).is_err(),
                2 => {
                    pairing.secured(A);
                    false
                }
                3 => pairing.saved(A),
                4 => pairing.cancel().is_some(),
                5 => pairing.expire(BEFORE).is_some(),
                6 => pairing.expire(DEADLINE).is_some(),
                _ => {
                    let _ = bonded.push([9; 6]);
                    false
                }
            };
            u32::from(reported)
        }

        fn explore(depth: u32, pairing: Pairing, bonded: &Vec<Address, MAX_DEVICES>, reports: u32) {
            assert_eq!(reports, u32::from(!pairing.is_open()), "{pairing:?}");
            if depth == 0 {
                return;
            }
            for event in 0..8 {
                let (mut pairing, mut bonded) = (pairing, bonded.clone());
                let reports = reports + step(event, &mut pairing, &mut bonded);
                explore(depth - 1, pairing, &bonded, reports);
            }
        }

        explore(6, searching(), &Vec::new(), 0);
    }
}
