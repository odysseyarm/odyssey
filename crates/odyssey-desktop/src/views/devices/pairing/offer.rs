//! Offers to pair a tracker that is plugged in next to a dongle, so that nobody has to find out
//! that the two need pairing.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, Subscription, Task};
use odyssey_hub_common::bond::Bond;
use odyssey_hub_common::device::Device;
use odyssey_hub_common::dongle::DongleInfo;

use super::card::{PairingCard, PairingEvent, Picked, has_dongle, ready_trackers, unused_dongle};
use super::{MAX_BONDS, on_runtime};
use crate::hub::{Hub, HubHandle};

/// A dongle that was just plugged in gets this long to reach the tracker it is paired with, before
/// it is offered to another one.
const TRACKER_AWAY: Duration = Duration::from_secs(15);

/// What a plugged-in tracker said about its pairings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Awaited,
    /// It can be paired, and doesn't reach this computer without its cable yet.
    Unpaired,
    /// It is or was paired with something here, or can't be.
    Settled,
}

/// Decides what to offer. A tracker is offered once: closing the card is a no for every tracker
/// that is plugged in then, until the app starts again.
#[derive(Debug, Default)]
struct Rule {
    /// The trackers that are plugged in and can be used.
    plugged: HashMap<[u8; 6], Answer>,
    declined: HashSet<[u8; 6]>,
    /// Since when each dongle that is paired hasn't reached its tracker.
    away: HashMap<String, Instant>,
}

impl Rule {
    /// Takes the latest lists and returns the trackers to ask for their pairings.
    fn update(&mut self, now: Instant, devices: &[Device], dongles: &[DongleInfo]) -> Vec<Device> {
        self.plugged
            .retain(|uuid, _| ready_trackers(devices).any(|device| device.uuid == *uuid));
        let mut ask = Vec::new();
        for device in ready_trackers(devices) {
            let answer = self.plugged.entry(device.uuid).or_insert_with(|| {
                ask.push(device.clone());
                Answer::Awaited
            });
            // Forgetting the pairing later doesn't bring the offer back.
            if has_dongle(device, dongles) {
                *answer = Answer::Settled;
            }
        }
        let is_away = |dongle: &DongleInfo| {
            !dongle.bonded_trackers.is_empty() && dongle.connected_devices.is_empty()
        };
        self.away.retain(|id, _| {
            dongles
                .iter()
                .any(|dongle| dongle.id == *id && is_away(dongle))
        });
        for dongle in dongles.iter().filter(|dongle| is_away(dongle)) {
            self.away.entry(dongle.id.clone()).or_insert(now);
        }
        ask
    }

    /// `bonds` is `None` if the tracker couldn't say.
    fn answered(&mut self, tracker: [u8; 6], bonds: Option<&[Bond]>) {
        if let Some(answer) = self.plugged.get_mut(&tracker)
            && *answer == Answer::Awaited
        {
            let can_pair = bonds.is_some_and(|bonds| {
                bonds.len() < MAX_BONDS && !bonds.iter().any(|bond| bond.this_computer)
            });
            *answer = if can_pair {
                Answer::Unpaired
            } else {
                Answer::Settled
            };
        }
    }

    fn decline(&mut self) {
        self.declined.extend(self.plugged.keys());
    }

    /// What to offer now. A side that somebody has to choose is not picked.
    fn offer(&self, now: Instant, dongles: &[DongleInfo]) -> Option<Picked> {
        // The first to answer isn't the only one yet.
        if self
            .plugged
            .values()
            .any(|answer| *answer == Answer::Awaited)
        {
            return None;
        }
        let mut trackers = self
            .plugged
            .iter()
            .filter(|(uuid, answer)| **answer == Answer::Unpaired && !self.declined.contains(*uuid))
            .map(|(uuid, _)| *uuid);
        let tracker = trackers.next()?;
        let dongle = if let Some(unused) = unused_dongle(dongles) {
            Some(unused.clone())
        } else {
            let mut away = self
                .away
                .iter()
                .filter(|(_, since)| now.duration_since(**since) >= TRACKER_AWAY)
                .map(|(id, _)| id);
            let first = away.next()?;
            away.next().is_none().then(|| first.clone())
        };
        Some(Picked {
            tracker: trackers.next().is_none().then_some(tracker),
            dongle,
        })
    }

    /// When time alone changes the offer.
    fn next_check(&self, now: Instant) -> Option<Duration> {
        self.away
            .values()
            .filter_map(|since| (*since + TRACKER_AWAY).checked_duration_since(now))
            .filter(|wait| !wait.is_zero())
            .min()
    }
}

struct Handle(Entity<PairingOffer>);

impl Global for Handle {}

/// The offer that shows on Home and Devices, if there is one.
pub(crate) struct PairingOffer {
    hub: Entity<Hub>,
    rule: Rule,
    card: Option<Entity<PairingCard>>,
    /// Looks again when time alone changes the offer.
    check: Option<Task<()>>,
    _subscription: Subscription,
}

/// The offered card paired this tracker.
impl EventEmitter<[u8; 6]> for PairingOffer {}

impl PairingOffer {
    /// The one of the app, so that every page shows the same offer.
    pub(crate) fn global(cx: &mut App) -> Entity<Self> {
        if let Some(handle) = cx.try_global::<Handle>() {
            return handle.0.clone();
        }
        let hub = cx.global::<HubHandle>().0.clone();
        let offer = cx.new(|cx| {
            let mut this = Self {
                rule: Rule::default(),
                card: None,
                check: None,
                _subscription: cx.observe(&hub, |this: &mut Self, _, cx| this.sync(cx)),
                hub,
            };
            this.sync(cx);
            this
        });
        cx.set_global(Handle(offer.clone()));
        offer
    }

    pub(crate) fn card(&self) -> Option<Entity<PairingCard>> {
        self.card.clone()
    }

    /// Somebody closed a card that pairs trackers.
    pub(in crate::views::devices) fn decline(&mut self, cx: &mut Context<'_, Self>) {
        self.rule.decline();
        self.card = None;
        cx.notify();
        self.sync(cx);
    }

    fn sync(&mut self, cx: &mut Context<'_, Self>) {
        let now = cx.background_executor().now();
        let hub = self.hub.read(cx);
        let ask = self.rule.update(now, &hub.devices, &hub.dongles);
        let offer = self.rule.offer(now, &hub.dongles);
        for device in ask {
            self.ask(device, cx);
        }
        let in_use = (self.card.as_ref()).is_some_and(|card| card.read(cx).in_use());
        match offer {
            Some(offer) if self.card.is_none() => self.show(offer, cx),
            None if self.card.is_some() && !in_use => {
                self.card = None;
                cx.notify();
            }
            _ => {}
        }
        self.check = self.rule.next_check(now).map(|wait| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, Self::sync);
            })
        });
    }

    /// Asks a tracker what it is paired with. The dongles that are plugged in don't know that it
    /// uses this computer's Bluetooth.
    fn ask(&mut self, device: Device, cx: &Context<'_, Self>) {
        let Some(service) = self.hub.read(cx).service() else {
            // The hub tells when it is back, and then this asks again.
            self.rule.plugged.remove(&device.uuid);
            return;
        };
        let tracker = device.uuid;
        let device = service.device(tracker);
        cx.spawn(async move |this, cx| {
            let bonds = on_runtime(async move { device.bonds().await }).await;
            if let Err(error) = &bonds {
                tracing::warn!("A tracker didn't say what it is paired with: {error}");
            }
            let _ = this.update(cx, |this, cx| {
                this.rule.answered(tracker, bonds.ok().as_deref());
                this.sync(cx);
            });
        })
        .detach();
    }

    fn show(&mut self, offer: Picked, cx: &mut Context<'_, Self>) {
        let card = cx.new(|cx| PairingCard::offered(self.hub.clone(), offer, cx));
        cx.subscribe(&card, |this, _, event, cx| match event {
            PairingEvent::Paired(tracker) => cx.emit(*tracker),
            PairingEvent::Closed => this.decline(cx),
        })
        .detach();
        self.card = Some(card);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use odyssey_hub_common::device::Transport;
    use odyssey_hub_common::dongle::BondedTracker;
    use odyssey_protocol::control::ble_address;
    use proptest::prelude::*;

    use super::super::card::tests::{dongle, tracker};
    use super::*;
    use crate::views::device_label::has_address;

    const LAST: u8 = 1;

    fn uuid(last: u8) -> [u8; 6] {
        tracker(last, "").uuid
    }

    fn paired(id: &str, last: u8) -> DongleInfo {
        DongleInfo {
            bonded_trackers: vec![BondedTracker {
                address: ble_address(uuid(last)),
                name: String::new(),
            }],
            ..dongle(id)
        }
    }

    fn connected(id: &str, last: u8) -> DongleInfo {
        DongleInfo {
            connected_devices: vec![ble_address(uuid(last))],
            ..paired(id, last)
        }
    }

    fn picked(last: impl Into<Option<u8>>, dongle: Option<&str>) -> Picked {
        Picked {
            tracker: last.into().map(uuid),
            dongle: dongle.map(str::to_owned),
        }
    }

    /// Plugs in trackers that aren't paired with anything.
    fn plug(rule: &mut Rule, now: Instant, trackers: &[Device], dongles: &[DongleInfo]) {
        for device in rule.update(now, trackers, dongles) {
            rule.answered(device.uuid, Some(&[]));
        }
    }

    #[test]
    fn an_unpaired_tracker_is_offered_an_unused_dongle() {
        let now = Instant::now();
        let mut rule = Rule::default();
        let trackers = [tracker(LAST, "Rifle")];
        assert_eq!(rule.update(now, &trackers, &[dongle("a")]).len(), 1);
        assert_eq!(rule.offer(now, &[dongle("a")]), None, "it hasn't answered");
        rule.answered(uuid(LAST), Some(&[]));
        assert_eq!(rule.offer(now, &[]), None);
        // An unused dongle goes before one that would forget its tracker.
        let dongles = [paired("a", 9), dongle("c"), dongle("b")];
        plug(&mut rule, now, &trackers, &dongles);
        let later = now + TRACKER_AWAY;
        assert_eq!(rule.offer(later, &dongles), Some(picked(LAST, Some("b"))));
        assert_eq!(rule.update(now, &trackers, &dongles).len(), 0, "once");
    }

    #[test]
    fn a_tracker_that_reaches_this_computer_without_its_cable_is_not_offered() {
        let now = Instant::now();
        let bond = |this_computer| Bond {
            bd_addr: [7; 6],
            connected: false,
            this_computer,
        };
        for (bonds, offered) in [
            (Some(vec![]), true),
            (Some(vec![bond(false); MAX_BONDS - 1]), true),
            (Some(vec![bond(false); MAX_BONDS]), false),
            (Some(vec![bond(false), bond(true)]), false),
            (None, false),
        ] {
            let mut rule = Rule::default();
            rule.update(now, &[tracker(LAST, "")], &[]);
            rule.answered(uuid(LAST), bonds.as_deref());
            assert_eq!(
                rule.offer(now, &[dongle("a")]).is_some(),
                offered,
                "{bonds:?}"
            );
        }
        // One that is only on Bluetooth can't be given a key.
        let on_bluetooth = Device {
            transport: Transport::UsbMux,
            ..tracker(LAST, "")
        };
        assert_eq!(Rule::default().update(now, &[on_bluetooth], &[]).len(), 0);
    }

    #[test]
    fn a_dongle_is_offered_to_another_tracker_only_after_its_own_stayed_away() {
        let start = Instant::now();
        let mut rule = Rule::default();
        let trackers = [tracker(LAST, "")];
        let away = [paired("a", 9)];
        plug(&mut rule, start, &trackers, &away);
        assert_eq!(rule.offer(start, &away), None);
        assert_eq!(rule.next_check(start), Some(TRACKER_AWAY));
        let later = start + TRACKER_AWAY;
        assert_eq!(rule.offer(later, &away), Some(picked(LAST, Some("a"))));
        assert_eq!(rule.next_check(later), None);

        // It connects after all, and is turned off later.
        let here = [connected("a", 9)];
        rule.update(later, &trackers, &here);
        assert_eq!(rule.offer(later, &here), None);
        rule.update(later, &trackers, &away);
        assert_eq!(rule.offer(later, &away), None);
        assert_eq!(rule.next_check(later), Some(TRACKER_AWAY));
    }

    #[test]
    fn nothing_is_offered_until_every_tracker_has_answered() {
        let now = Instant::now();
        let mut rule = Rule::default();
        let dongles = [dongle("a")];
        rule.update(now, &[tracker(1, ""), tracker(2, "")], &dongles);
        rule.answered(uuid(2), Some(&[]));
        assert_eq!(rule.offer(now, &dongles), None);
        rule.answered(uuid(1), None);
        assert_eq!(rule.offer(now, &dongles), Some(picked(2, Some("a"))));
    }

    #[test]
    fn whoever_has_several_chooses() {
        let start = Instant::now();
        let mut rule = Rule::default();
        let dongles = [paired("a", 8), paired("b", 9)];
        plug(
            &mut rule,
            start,
            &[tracker(1, ""), tracker(2, "")],
            &dongles,
        );
        assert_eq!(
            rule.offer(start + TRACKER_AWAY, &dongles),
            Some(picked(None, None))
        );
    }

    #[test]
    fn a_no_is_for_every_tracker_that_is_plugged_in() {
        let now = Instant::now();
        let mut rule = Rule::default();
        let dongles = [dongle("a")];
        let two = [tracker(1, ""), tracker(2, "")];
        plug(&mut rule, now, &two, &dongles);
        rule.decline();
        assert_eq!(rule.offer(now, &dongles), None);
        // Plugging one in again doesn't ask again. A new one does.
        plug(&mut rule, now, &[], &dongles);
        plug(&mut rule, now, &two, &dongles);
        assert_eq!(rule.offer(now, &dongles), None);
        let three = [tracker(1, ""), tracker(2, ""), tracker(3, "")];
        plug(&mut rule, now, &three, &dongles);
        assert_eq!(rule.offer(now, &dongles), Some(picked(3, Some("a"))));
    }

    #[test]
    fn forgetting_a_pairing_does_not_bring_the_offer_back() {
        let now = Instant::now();
        let mut rule = Rule::default();
        let trackers = [tracker(LAST, "")];
        plug(&mut rule, now, &trackers, &[paired("a", LAST)]);
        let forgotten = [dongle("a")];
        plug(&mut rule, now, &trackers, &forgotten);
        assert_eq!(rule.offer(now, &forgotten), None);
        plug(&mut rule, now, &[], &forgotten);
        plug(&mut rule, now, &trackers, &forgotten);
        assert_eq!(rule.offer(now, &forgotten), Some(picked(LAST, Some("a"))));
    }

    #[gpui::test]
    fn the_card_comes_and_goes_with_the_offer(cx: &mut gpui::TestAppContext) {
        crate::test_app::start(cx);
        let hub = cx.read(|cx| cx.global::<HubHandle>().0.clone());
        let offer = cx.update(PairingOffer::global);
        let shows =
            |cx: &gpui::TestAppContext| offer.read_with(cx, |offer, _| offer.card.is_some());
        let set = |dongles: &[DongleInfo], cx: &mut gpui::TestAppContext| {
            hub.update(cx, |hub, cx| {
                hub.devices = vec![tracker(LAST, "Rifle")];
                hub.dongles = dongles.to_vec();
                cx.notify();
            });
            // There is no hub to ask, so the answer comes from here.
            offer.update(cx, |offer, cx| {
                offer.rule.plugged.insert(uuid(LAST), Answer::Unpaired);
                offer.sync(cx);
            });
        };
        set(&[], cx);
        assert!(!shows(cx));
        set(&[dongle("a")], cx);
        assert!(shows(cx));
        set(&[], cx);
        assert!(!shows(cx), "the dongle is gone");

        // Nothing but time passes.
        set(&[paired("a", 9)], cx);
        assert!(!shows(cx));
        cx.executor().advance_clock(TRACKER_AWAY);
        cx.run_until_parked();
        assert!(shows(cx));

        let card = offer.read_with(cx, |offer, _| offer.card.clone().expect("it shows"));
        card.update(cx, |_, cx| cx.emit(PairingEvent::Closed));
        assert!(!shows(cx));
        set(&[dongle("b")], cx);
        assert!(!shows(cx), "no means no");
    }

    #[derive(Clone, Debug)]
    enum Step {
        Trackers(Vec<u8>),
        /// For each dongle, the tracker that it is paired with and whether that one is connected.
        Dongles(Vec<(Option<u8>, bool)>),
        Decline,
        Wait(u64),
    }

    fn steps() -> impl Strategy<Value = Vec<Step>> {
        let trackers = proptest::collection::btree_set(1..4_u8, 0..3);
        let dongle = (proptest::option::of(1..5_u8), any::<bool>());
        proptest::collection::vec(
            prop_oneof![
                4 => trackers.prop_map(|list| Step::Trackers(list.into_iter().collect())),
                4 => proptest::collection::vec(dongle, 0..3).prop_map(Step::Dongles),
                1 => Just(Step::Decline),
                2 => (0..20_u64).prop_map(Step::Wait),
            ],
            1..30,
        )
    }

    proptest! {
        #[test]
        fn an_offer_never_takes_something_that_works(steps in steps()) {
            let mut now = Instant::now();
            let mut rule = Rule::default();
            let (mut trackers, mut dongles) = (Vec::new(), Vec::new());
            let mut declined = HashSet::new();
            for step in steps {
                match step {
                    Step::Trackers(list) => {
                        trackers = list.into_iter().map(|last| tracker(last, "")).collect();
                    }
                    Step::Dongles(list) => {
                        dongles = (list.into_iter().zip(["a", "b", "c"]))
                            .map(|((last, is_connected), id)| match last {
                                Some(last) if is_connected => connected(id, last),
                                Some(last) => paired(id, last),
                                None => dongle(id),
                            })
                            .collect();
                    }
                    Step::Decline => {
                        rule.decline();
                        declined.extend(trackers.iter().map(|device| device.uuid));
                    }
                    Step::Wait(seconds) => now += Duration::from_secs(seconds),
                }
                plug(&mut rule, now, &trackers, &dongles);
                let Some(offer) = rule.offer(now, &dongles) else { continue };
                if let Some(tracker) = offer.tracker {
                    let device = trackers.iter().find(|device| device.uuid == tracker);
                    let device = device.expect("an offered tracker is plugged in");
                    prop_assert!(!declined.contains(&tracker));
                    let pairings = dongles.iter().flat_map(|dongle| &dongle.bonded_trackers);
                    prop_assert!(pairings.clone().all(|paired| !has_address(device, paired.address)));
                }
                if let Some(id) = offer.dongle {
                    let dongle = dongles.iter().find(|dongle| dongle.id == id);
                    let dongle = dongle.expect("an offered dongle is plugged in");
                    prop_assert!(dongle.connected_devices.is_empty());
                    let has_unused = dongles.iter().any(|dongle| dongle.bonded_trackers.is_empty());
                    prop_assert!(!has_unused || dongle.bonded_trackers.is_empty());
                }
            }
        }
    }
}
