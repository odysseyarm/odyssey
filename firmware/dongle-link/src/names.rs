use heapless::{String, Vec};
use odyssey_protocol::v1::MAX_DEVICES;

use crate::Address;

pub type Name = String<32>;

/// Places for the paired trackers and the one being paired.
const PLACES: usize = MAX_DEVICES + 1;

/// The names the dongle's own trackers advertise.
///
/// Every Bluetooth device nearby advertises, so names are kept only for addresses the dongle
/// connects to. Otherwise strangers would take the few places first.
#[derive(Debug, Default)]
pub struct Names(Vec<(Address, Name), PLACES>);

impl Names {
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Keeps names for `trackers` only.
    pub fn retain(&mut self, trackers: &[Address]) {
        self.0.retain(|(address, _)| trackers.contains(address));
        for &tracker in trackers {
            self.track(tracker);
        }
    }

    /// Makes room for the name of `tracker`. Does nothing if other trackers hold every place.
    pub fn track(&mut self, tracker: Address) {
        if self.get(tracker).is_none() {
            let _ = self.0.push((tracker, Name::new()));
        }
    }

    /// Notes the name `address` advertises, if the dongle keeps names for it.
    pub fn heard(&mut self, address: Address, name: Name) {
        if let Some((_, known)) = self.0.iter_mut().find(|(known, _)| *known == address) {
            *known = name;
        }
    }

    /// The name of `tracker`, empty if it has not been heard yet.
    #[must_use]
    pub fn get(&self, tracker: Address) -> Option<&Name> {
        let (_, name) = self.0.iter().find(|(known, _)| *known == tracker)?;
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Address = [1; 6];
    const B: Address = [2; 6];
    const STRANGERS: [Address; 5] = [[101; 6], [102; 6], [103; 6], [104; 6], [105; 6]];

    fn name(text: &str) -> Name {
        Name::try_from(text).unwrap()
    }

    #[test]
    fn strangers_never_push_out_a_tracker() {
        let mut names = Names::new();
        names.retain(&[A]);
        for stranger in STRANGERS {
            names.heard(stranger, name("Headphones"));
            assert_eq!(names.get(stranger), None);
        }
        names.heard(A, name("Left hand"));
        assert_eq!(names.get(A), Some(&name("Left hand")));

        // The tracker found by a pairing gets a place too, and a new name replaces the old one.
        names.track(B);
        names.heard(B, name("New"));
        names.heard(A, name("Right hand"));
        assert_eq!(names.get(B), Some(&name("New")));
        assert_eq!(names.get(A), Some(&name("Right hand")));
    }

    #[test]
    fn a_name_stays_until_its_tracker_goes() {
        let mut names = Names::new();
        names.retain(&[A, B]);
        names.heard(A, name("A"));
        names.heard(B, name("B"));
        names.retain(&[B, STRANGERS[0]]);
        assert_eq!(names.get(A), None);
        assert_eq!(names.get(B), Some(&name("B")));
        assert_eq!(names.get(STRANGERS[0]), Some(&Name::new()));
    }
}
