use std::collections::BTreeSet;

use odyssey_common::ScreenId;
use odyssey_hub_common::accessory::DiscoveredAccessory;
use proptest::prelude::*;
use proptest::sample::Index;

use super::*;

const A: Address = [1; 6];
const B: Address = [2; 6];
const SCREEN: ScreenId = ScreenId::new(0);

fn first() -> AccessoryRadio {
    AccessoryRadio::Native { id: "first".into() }
}

fn dongle() -> AccessoryRadio {
    AccessoryRadio::Dongle {
        id: "dongle".into(),
    }
}

fn accessory(ty: AccessoryType, radio: AccessoryRadio) -> AccessoryInfo {
    AccessoryInfo {
        radio,
        ..AccessoryInfo::with_defaults("test", ty)
    }
}

fn mag() -> AccessoryInfo {
    accessory(AccessoryType::DryFireMag, AccessoryRadio::System)
}

fn board() -> AccessoryInfo {
    let ty = AccessoryType::MarkerControlBoard;
    AccessoryInfo {
        screen_id: Some(SCREEN),
        ..accessory(ty, AccessoryRadio::System)
    }
}

fn version(patch: u8) -> FirmwareVersion {
    format!("0.1.{patch}").parse().unwrap()
}

fn answered(patch: u8, problem: Option<AccessoryProblem>) -> MarkerUpdateStatus {
    MarkerUpdateStatus {
        ota_version: Some(version(patch).to_string()),
        problem,
    }
}

struct Running {
    address: Address,
    generation: u64,
    radio: AccessoryRadio,
    ty: AccessoryType,
    kind: Kind,
    request: Option<u32>,
    stopping: bool,
}

/// Plays the manager without any tasks, and checks what the plan must keep to at every step.
struct Manager {
    now: Instant,
    plan: Plan<u32>,
    configured: AccessoryInfoMap,
    running: Vec<Running>,
    /// Requests that got no answer yet.
    waiting: BTreeSet<u32>,
    refused: Vec<(u32, AccessoryProblem)>,
    requests: u32,
}

impl Manager {
    /// Has the default radio `first`, which can be used.
    fn new(configured: impl IntoIterator<Item = (Address, AccessoryInfo)>) -> Self {
        let configured: AccessoryInfoMap = configured.into_iter().collect();
        let mut manager = Self {
            now: Instant::now(),
            plan: Plan::new(configured.clone(), MarkerDemandCounts::default()),
            configured,
            running: Vec::new(),
            waiting: BTreeSet::new(),
            refused: Vec::new(),
            requests: 0,
        };
        manager.plan.enumerated(None, HashMap::new());
        manager.set_radio(&first(), Some((true, true)));
        manager.make_default(Some(&first()));
        manager
    }

    fn set_radio(&mut self, radio: &AccessoryRadio, state: Option<(bool, bool)>) {
        let is_default = self
            .plan
            .radio_mut(radio)
            .is_some_and(|radio| radio.is_default);
        self.plan.remove_radio(radio);
        if let Some((available, accessory_supported)) = state {
            self.plan.add_radio(AccessoryRadioInfo {
                available,
                accessory_supported,
                is_default,
                ..empty_radio(radio.clone(), "test".into())
            });
        }
    }

    /// `radio` hears these accessories and no others.
    fn hear(&mut self, radio: &AccessoryRadio, addresses: &[Address]) {
        if let Some(info) = self.plan.radio_mut(radio) {
            let heard = addresses.iter().map(|&address| DiscoveredAccessory {
                address,
                name: "test".into(),
                ty: AccessoryType::DryFireMag,
                pairing_window_expires_at_ms: None,
            });
            info.nearby = heard.collect();
        }
    }

    fn make_default(&mut self, default: Option<&AccessoryRadio>) {
        for radio in [first(), dongle()] {
            if let Some(info) = self.plan.radio_mut(&radio) {
                info.is_default = Some(&radio) == default;
            }
        }
    }

    fn configure(&mut self, address: Address, info: Option<AccessoryInfo>) {
        self.configured.remove(&address);
        self.configured
            .extend(info.into_iter().map(|info| (address, info)));
        self.plan.configure(self.configured.clone());
    }

    fn demand(&mut self, count: usize) {
        let mut demand = MarkerDemandCounts::default();
        demand[SCREEN.index()] = count;
        self.plan.demand(demand);
    }

    /// Returns the request's number, or `None` if it has to wait for another one.
    fn request(&mut self, address: Address, info: AccessoryInfo) -> Option<u32> {
        self.requests += 1;
        let request = self.requests;
        match self.plan.request(address, info, request) {
            Ok(()) => {
                assert!(self.waiting.insert(request));
                Some(request)
            }
            Err(back) => {
                assert_eq!(back, request);
                None
            }
        }
    }

    /// Does what the plan says. Returns whether there was anything to do.
    fn run(&mut self) -> bool {
        let steps = self.plan.steps(self.now);
        let busy = !steps.is_empty();
        for step in steps {
            match step {
                Step::Start(start) => self.start(start),
                Step::Stop {
                    address,
                    generation,
                } => {
                    let session = self
                        .session_mut(address)
                        .expect("only a session is stopped");
                    assert_eq!(session.generation, generation);
                    assert!(!session.stopping, "stopped once");
                    session.stopping = true;
                }
                Step::Refuse { request, problem } => {
                    assert!(self.waiting.remove(&request), "one answer");
                    self.refused.push((request, problem));
                }
            }
        }
        assert_eq!(self.plan.steps(self.now), [], "nothing is forgotten");
        assert!(
            self.plan
                .next_check(self.now)
                .is_none_or(|at| at > self.now)
        );
        busy
    }

    fn start(&mut self, start: Start<u32>) {
        assert!(
            self.session(start.address).is_none(),
            "one session at a time"
        );
        assert!(
            self.running
                .iter()
                .all(|session| session.generation != start.generation)
        );
        let radio = self.plan.radio_mut(&start.radio).unwrap();
        assert!(radio.available && radio.accessory_supported);
        let kind = start.work.kind();
        let request = match start.work {
            Work::Requested(request) => {
                assert!(self.waiting.contains(&request));
                Some(request)
            }
            Work::Resident | Work::VersionCheck => {
                assert_eq!(start.info, self.configured[&start.address]);
                None
            }
        };
        self.running.push(Running {
            address: start.address,
            generation: start.generation,
            radio: start.radio,
            ty: start.info.ty,
            kind,
            request,
            stopping: false,
        });
    }

    fn session(&self, address: Address) -> Option<&Running> {
        self.running
            .iter()
            .find(|session| session.address == address)
    }

    fn session_mut(&mut self, address: Address) -> Option<&mut Running> {
        self.running
            .iter_mut()
            .find(|session| session.address == address)
    }

    /// What runs at `address`, and whether it was asked to end.
    fn runs(&self, address: Address) -> Option<(Kind, bool)> {
        self.session(address)
            .map(|session| (session.kind, session.stopping))
    }

    fn report(&mut self, address: Address, status: SessionStatus) {
        let generation = self.session(address).unwrap().generation;
        self.plan.reported(address, generation, status);
    }

    /// The session at `address` disconnects and is over.
    fn end(&mut self, address: Address) {
        let session = self.running.iter().position(|s| s.address == address);
        let session = self.running.remove(session.unwrap());
        if let Some(request) = session.request {
            assert!(self.waiting.remove(&request), "one answer");
        }
        self.plan.ended(address, session.generation);
    }

    /// Lets every session end that was asked to, until nothing changes any more.
    fn settle(&mut self) {
        for _ in 0..10 {
            let busy = self.run();
            let stopping: Vec<_> = self
                .running
                .iter()
                .filter(|session| session.stopping)
                .map(|session| session.address)
                .collect();
            if !busy && stopping.is_empty() {
                return;
            }
            for address in stopping {
                self.end(address);
            }
        }
        panic!("the plan never settles");
    }

    fn published(&self, radio: &AccessoryRadio) -> AccessoryRadioInfo {
        let (radios, _) = self.plan.published();
        radios
            .into_iter()
            .find(|info| info.radio == *radio)
            .unwrap()
    }

    /// How clients see the accessory at `address`, which belongs to `radio`.
    fn link(
        &self,
        radio: &AccessoryRadio,
        address: Address,
    ) -> (AccessoryConnectionState, Option<AccessoryProblem>) {
        let mut connections = self.published(radio).connections.into_iter();
        let link = connections.find(|link| link.address == address).unwrap();
        (link.state, link.problem)
    }

    fn state(&self, radio: &AccessoryRadio, address: Address) -> AccessoryConnectionState {
        self.link(radio, address).0
    }
}

#[test]
fn a_request_starts_when_the_session_before_it_has_ended() {
    let mut manager = Manager::new([(A, mag())]);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, false)));

    let request = manager.request(A, mag());
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, true)));
    manager.end(A);
    manager.run();
    assert_eq!(manager.session(A).unwrap().request, request);

    manager.end(A);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, false)));
}

#[test]
fn a_second_request_has_to_wait_for_the_first() {
    let mut manager = Manager::new([(A, mag()), (B, mag())]);
    manager.run();
    assert!(manager.request(A, mag()).is_some());
    assert_eq!(manager.request(A, mag()), None, "one is parked");
    assert!(manager.request(B, mag()).is_some());
    manager.settle();
    assert_eq!(manager.request(A, mag()), None, "one is running");
    manager.end(A);
    assert!(manager.request(A, mag()).is_some());
}

#[test]
fn a_request_without_a_radio_hears_why() {
    let mut manager = Manager::new([]);
    let elsewhere = accessory(AccessoryType::DryFireMag, dongle());
    let missing = manager.request(A, elsewhere.clone()).unwrap();
    manager.run();
    manager.set_radio(&dongle(), Some((true, false)));
    let just_found = manager.request(A, elsewhere.clone()).unwrap();
    manager.run();
    manager.plan.radio_mut(&dongle()).unwrap().problem = Some(AccessoryProblem::DongleOutdated);
    let outdated = manager.request(A, elsewhere).unwrap();
    manager.run();
    let expected = [
        (missing, AccessoryProblem::DongleUnplugged),
        (just_found, AccessoryProblem::NotReady),
        (outdated, AccessoryProblem::DongleOutdated),
    ];
    assert_eq!(manager.refused, expected);
}

#[test]
fn requests_that_never_started_come_back_at_the_end() {
    let mut manager = Manager::new([(A, mag()), (B, mag())]);
    let running = manager.request(B, mag());
    manager.run();
    let parked = manager.request(A, mag());
    manager.run();
    assert_eq!(manager.session(B).unwrap().request, running);
    assert_eq!(manager.plan.give_up(), [parked.unwrap()]);
}

#[test]
fn a_version_check_gives_way_to_a_request() {
    let mut manager = Manager::new([(A, board())]);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::VersionCheck, false)));
    let request = manager.request(A, board());
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::VersionCheck, true)));
    manager.end(A);
    manager.run();
    assert_eq!(manager.session(A).unwrap().request, request);
}

#[test]
fn version_checks_back_off_until_the_marker_answers() {
    let mut manager = Manager::new([(A, board())]);
    for wait in [10, 20, 40, 80, 160, 300, 300] {
        manager.settle();
        assert_eq!(manager.runs(A), Some((Kind::VersionCheck, false)));
        manager.end(A);
        manager.settle();
        assert_eq!(manager.runs(A), Some((Kind::Resident, false)));
        let due = manager.plan.next_check(manager.now).unwrap();
        assert_eq!((due - manager.now).as_secs(), wait);
        manager.now = due - Duration::from_millis(1);
        assert!(!manager.run());
        manager.now = due;
    }
    // One that needs an update is asked again, but is in reach.
    manager.settle();
    let outdated = AccessoryProblem::BoardOutdated;
    manager.plan.marker_updated(A, answered(3, Some(outdated)));
    manager.end(A);
    manager.settle();
    manager.now = manager.plan.next_check(manager.now).unwrap();
    manager.settle();
    let due = manager.plan.next_check(manager.now).unwrap();
    assert_eq!(due - manager.now, CHECK_RETRY);

    // One that is up to date isn't, and one that was removed isn't either.
    manager.plan.marker_updated(A, answered(4, None));
    manager.end(A);
    manager.settle();
    manager.now = due;
    manager.settle();
    assert_eq!(manager.runs(A), Some((Kind::Resident, false)));
    manager.configure(A, None);
    manager.settle();
    assert_eq!(manager.runs(A), None);
    assert!(manager.plan.checks.is_empty());
    assert!(manager.plan.marker_updates.is_empty());
}

#[test]
fn a_version_check_of_a_removed_board_ends_by_itself() {
    let mut manager = Manager::new([(A, board())]);
    manager.run();
    manager.configure(A, None);
    assert!(!manager.run());
    manager.plan.marker_updated(A, answered(3, None));
    assert!(manager.plan.marker_updates.is_empty());
    manager.end(A);
    manager.settle();
    assert_eq!(manager.runs(A), None);
}

#[test]
fn a_parked_version_check_is_dropped_when_its_board_changes() {
    let moved = accessory(AccessoryType::MarkerControlBoard, first());
    for change in [None, Some(moved)] {
        let mut manager = Manager::new([(A, board())]);
        manager.run();
        manager.end(A);
        manager.run();
        manager.now = manager.plan.next_check(manager.now).unwrap();
        manager.run();
        assert_eq!(manager.runs(A), Some((Kind::Resident, true)));

        manager.configure(A, change.clone());
        manager.end(A);
        manager.run();
        let resident = change.map(|_| (Kind::Resident, false));
        assert_eq!(manager.runs(A), resident);
    }
}

#[test]
fn a_marker_in_use_is_not_asked_for_its_version() {
    let mut manager = Manager::new([(A, board())]);
    manager.demand(1);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, false)));
    assert_eq!(manager.plan.next_check(manager.now), None);
    manager.demand(0);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, true)));
    manager.settle();
    assert_eq!(manager.runs(A), Some((Kind::VersionCheck, false)));
}

#[test]
fn a_board_updated_over_usb_is_asked_for_its_version_again() {
    let mut manager = Manager::new([(A, board())]);
    let known = |manager: &Manager| {
        let link = manager.published(&first()).connections.remove(0);
        link.firmware_version
    };
    manager.plan.marker_updated(A, answered(3, None));
    manager.plan.seen_on_usb(A, version(3));
    assert_eq!(known(&manager).as_deref(), Some("0.1.3"));
    manager.plan.seen_on_usb(A, version(4));
    assert_eq!(known(&manager), None);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::VersionCheck, false)));

    // After an update over the radio, USB still shows the version before it for a moment.
    manager.plan.marker_updated(A, answered(5, None));
    manager.plan.seen_on_usb(A, version(4));
    assert_eq!(known(&manager).as_deref(), Some("0.1.5"));
}

#[test]
fn what_an_earlier_session_says_does_not_count() {
    let mut manager = Manager::new([(A, mag())]);
    manager.run();
    let earlier = manager.session(A).unwrap().generation;
    manager.end(A);
    manager.run();
    manager.plan.reported(A, earlier, SessionStatus::Connected);
    assert!(!manager.plan.published().1[&A].1);
    manager.plan.ended(A, earlier);
    assert!(!manager.run(), "the new session goes on");
}

#[test]
fn a_session_ends_when_its_accessory_or_radio_changes() {
    let mut manager = Manager::new([(A, mag())]);
    manager.set_radio(&dongle(), Some((true, true)));
    manager.run();
    // Another name for the same radio changes nothing.
    manager.configure(A, Some(accessory(AccessoryType::DryFireMag, first())));
    assert!(!manager.run());

    manager.configure(A, Some(accessory(AccessoryType::MantisX, first())));
    manager.settle();
    assert_eq!(manager.session(A).unwrap().ty, AccessoryType::MantisX);

    manager.configure(A, Some(mag()));
    manager.settle();
    assert_eq!(manager.session(A).unwrap().radio, first());
    manager.make_default(Some(&dongle()));
    manager.settle();
    assert_eq!(manager.session(A).unwrap().radio, dongle());

    manager.configure(A, None);
    manager.settle();
    assert_eq!(manager.runs(A), None);
}

#[test]
fn a_session_goes_on_while_its_radio_starts_the_scan_again() {
    let mut manager = Manager::new([(A, mag())]);
    manager.run();
    // Until the scan runs, a dongle hasn't told again that it can do accessories.
    manager.set_radio(&first(), Some((true, false)));
    assert!(!manager.run());
    manager.set_radio(&first(), Some((true, true)));
    assert!(!manager.run());

    manager.set_radio(&first(), Some((false, true)));
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, true)));
}

#[test]
fn an_accessory_never_moves_to_another_radio_by_itself() {
    let mag = accessory(AccessoryType::DryFireMag, dongle());
    let mut manager = Manager::new([(A, mag.clone())]);
    manager.set_radio(&dongle(), Some((true, true)));
    for radio in [first(), dongle()] {
        manager.hear(&radio, &[A]);
    }
    manager.run();
    manager.report(A, SessionStatus::Connected);
    assert_eq!(manager.published(&first()).connections, []);
    assert_eq!(
        manager.state(&dongle(), A),
        AccessoryConnectionState::Connected
    );
    assert_eq!(manager.plan.published().1[&A], (mag.clone(), true));

    manager.set_radio(&dongle(), None);
    manager.run();
    assert_eq!(manager.runs(A), Some((Kind::Resident, true)));
    assert!(!manager.published(&dongle()).available);
    assert_eq!(
        manager.state(&dongle(), A),
        AccessoryConnectionState::RadioUnavailable
    );
    assert_eq!(manager.plan.published().1[&A], (mag, false));
    manager.settle();
    assert_eq!(manager.runs(A), None);
}

#[test]
fn an_adapter_counts_its_connections_and_has_no_limit() {
    let mut manager = Manager::new((0..11).map(|n| ([n; 6], mag())));
    manager.run();
    for n in 0..11 {
        let status = match n {
            0..8 => SessionStatus::Connected,
            8 | 9 => SessionStatus::Connecting,
            _ => SessionStatus::Searching,
        };
        manager.report([n; 6], status);
    }
    let radio = manager.published(&first());
    assert_eq!(
        (radio.connected_accessories, radio.connecting_accessories),
        (8, 2)
    );
    assert_eq!((radio.capacity, radio.accessory_capacity), (None, None));
    let (_, map) = manager.plan.published();
    assert_eq!(map.values().filter(|(_, connected)| *connected).count(), 8);
}

#[test]
fn a_board_that_needs_an_update_says_so_until_it_has_one() {
    let mut manager = Manager::new([(A, board())]);
    manager.hear(&first(), &[A]);
    for (problem, state) in [
        (
            Some(AccessoryProblem::BoardOutdated),
            AccessoryConnectionState::Failed,
        ),
        (None, AccessoryConnectionState::Idle),
    ] {
        manager.plan.marker_updated(A, answered(3, problem.clone()));
        assert_eq!(manager.link(&first(), A), (state, problem));
        assert!(!manager.plan.published().1[&A].1);
    }
}

#[test]
fn an_accessory_that_is_off_is_out_of_range_and_not_a_failure() {
    use AccessoryConnectionState as State;

    let failed = || SessionStatus::Failed("no answer".into());
    for info in [mag(), board()] {
        let mut manager = Manager::new([(A, info)]);
        manager.demand(1);
        manager.run();
        for (status, heard, off) in [
            (SessionStatus::Idle, State::Idle, State::OutOfRange),
            (
                SessionStatus::Searching,
                State::Connecting,
                State::OutOfRange,
            ),
            (
                SessionStatus::Connecting,
                State::Connecting,
                State::OutOfRange,
            ),
            (failed(), State::Failed, State::OutOfRange),
            // A shot sensor doesn't advertise while it is connected.
            (SessionStatus::Connected, State::Connected, State::Connected),
        ] {
            manager.report(A, status);
            manager.hear(&first(), &[A]);
            assert_eq!(manager.state(&first(), A), heard);
            manager.hear(&first(), &[B]);
            assert_eq!(manager.link(&first(), A), (off, None));
        }
    }
}

#[test]
fn someone_who_pairs_an_accessory_sees_it_connect() {
    let mut manager = Manager::new([]);
    manager.request(A, mag());
    manager.run();
    manager.report(A, SessionStatus::Connecting);
    assert_eq!(
        manager.state(&first(), A),
        AccessoryConnectionState::Connecting
    );
}

/// Each tells the user something else to do.
#[test]
fn a_radio_that_cannot_be_used_says_why() {
    use AccessoryProblem as Problem;
    type Situation = fn(&mut Manager);

    let on_dongle = || accessory(AccessoryType::DryFireMag, dongle());
    let native = |id: &str| {
        let radio = AccessoryRadio::Native { id: id.into() };
        accessory(AccessoryType::DryFireMag, radio)
    };
    let stack = || Problem::from("the Bluetooth service stopped");
    let turned_off: Situation = |manager| manager.set_radio(&first(), Some((false, true)));
    let gone: Situation = |manager| manager.set_radio(&first(), None);
    let failed: Situation = |manager| {
        manager.set_radio(&first(), None);
        let problem = "the Bluetooth service stopped".into();
        manager.plan.enumerated(Some(problem), HashMap::new());
    };
    let off_on_windows: Situation = |manager| {
        manager.set_radio(&first(), None);
        let problem = AccessoryProblem::RadioOff;
        manager.plan.enumerated(Some(problem), HashMap::new());
    };
    let nothing: Situation = |_| {};
    let needs_attention: Situation = |manager| {
        let problem = Some(AccessoryProblem::DongleUnusable);
        manager
            .plan
            .enumerated(None, [("dongle".into(), problem)].into());
    };
    let old_dongle: Situation = |manager| {
        manager.set_radio(&dongle(), Some((true, false)));
        manager.plan.radio_mut(&dongle()).unwrap().problem = Some(AccessoryProblem::DongleOutdated);
    };
    for (what, info, happens, expected) in [
        ("turned off", mag(), turned_off, Problem::RadioOff),
        ("turned off", native("first"), turned_off, Problem::RadioOff),
        ("off on Windows", mag(), off_on_windows, Problem::RadioOff),
        ("no adapter", mag(), gone, Problem::NoRadio),
        (
            "another adapter",
            native("second"),
            nothing,
            Problem::NoRadio,
        ),
        ("broken", mag(), failed, stack()),
        ("unplugged", on_dongle(), nothing, Problem::DongleUnplugged),
        // What is wrong with the computer's own Bluetooth is no news about a dongle.
        ("unplugged", on_dongle(), failed, Problem::DongleUnplugged),
        (
            "old dongle",
            on_dongle(),
            old_dongle,
            Problem::DongleOutdated,
        ),
        // It is plugged in, so "plug it in" would be wrong.
        (
            "no permission",
            on_dongle(),
            needs_attention,
            Problem::DongleUnusable,
        ),
    ] {
        let mut manager = Manager::new([(A, info.clone())]);
        happens(&mut manager);
        manager.settle();
        let radio = manager.plan.route(&info.radio).unwrap_or(&info.radio);
        let radio = manager.published(radio);
        assert_eq!(radio.problem, Some(expected.clone()), "{what}");
        let link = &radio.connections[0];
        assert_eq!(link.state, AccessoryConnectionState::RadioUnavailable);
        assert_eq!(link.problem, Some(expected), "{what}");
    }
}

/// Otherwise every start of Odyssey would show a false alarm for a moment.
#[test]
fn a_radio_that_nobody_has_asked_yet_is_no_problem() {
    let info = accessory(AccessoryType::DryFireMag, dongle());
    let not_listed = Plan::<u32>::new([(A, info.clone())].into(), MarkerDemandCounts::default());
    let mut just_found = Manager::new([(A, info.clone())]);
    just_found.set_radio(&dongle(), Some((true, false)));
    let mut starting = Manager::new([(A, info)]);
    let unusable = [("dongle".into(), None)].into();
    starting.plan.enumerated(None, unusable);
    for plan in [&not_listed, &just_found.plan, &starting.plan] {
        let (radios, _) = plan.published();
        let radio = radios.iter().find(|radio| radio.radio == dongle()).unwrap();
        assert_eq!(radio.problem, None);
        let link = &radio.connections[0];
        assert_eq!(
            (link.state, &link.problem),
            (AccessoryConnectionState::Connecting, &None)
        );
    }
}

/// Anything that can happen to the manager.
#[derive(Clone, Debug)]
enum Happening {
    Configure(Address, Option<AccessoryInfo>),
    Demand(usize),
    Radio(AccessoryRadio, Option<(bool, bool)>),
    Default(Option<AccessoryRadio>),
    Request(Address, AccessoryInfo),
    Report(Index, SessionStatus),
    /// A session ends, whether it was asked to or not.
    End(Index),
    MarkerUpdate(Address, Option<AccessoryProblem>),
    Hear(AccessoryRadio, Vec<Address>),
    Usb(Address, u8),
    Wait(u64),
}

fn happening() -> impl Strategy<Value = Happening> {
    let address = || prop::sample::select(vec![A, B, [3; 6]]);
    let radio = || prop::sample::select(vec![first(), dongle()]);
    let info = || {
        let types = [
            AccessoryType::DryFireMag,
            AccessoryType::MarkerControlBoard,
            AccessoryType::MantisX,
        ];
        let radios = [AccessoryRadio::System, first(), dongle()];
        let types = prop::sample::select(types.to_vec());
        let radios = prop::sample::select(radios.to_vec());
        (types, radios, any::<bool>()).prop_map(|(ty, radio, on_screen)| AccessoryInfo {
            screen_id: on_screen.then_some(SCREEN),
            ..accessory(ty, radio)
        })
    };
    let status = prop_oneof![
        Just(SessionStatus::Idle),
        Just(SessionStatus::Searching),
        Just(SessionStatus::Connecting),
        Just(SessionStatus::Connected),
        Just(SessionStatus::Failed("no answer".into())),
    ];
    prop_oneof![
        3 => (address(), prop::option::weighted(0.8, info()))
            .prop_map(|(address, info)| Happening::Configure(address, info)),
        1 => (0..2_usize).prop_map(Happening::Demand),
        2 => (radio(), prop::option::weighted(0.8, any::<(bool, bool)>()))
            .prop_map(|(radio, state)| Happening::Radio(radio, state)),
        1 => prop::option::weighted(0.8, radio()).prop_map(Happening::Default),
        2 => (address(), info()).prop_map(|(address, info)| Happening::Request(address, info)),
        2 => (any::<Index>(), status).prop_map(|(session, status)| Happening::Report(session, status)),
        4 => any::<Index>().prop_map(Happening::End),
        1 => (address(), prop::option::of(Just(AccessoryProblem::BoardOutdated)))
            .prop_map(|(address, problem)| Happening::MarkerUpdate(address, problem)),
        2 => (radio(), prop::collection::vec(address(), 0..3))
            .prop_map(|(radio, heard)| Happening::Hear(radio, heard)),
        1 => (address(), 0..3_u8).prop_map(|(address, patch)| Happening::Usb(address, patch)),
        2 => (0..400_u64).prop_map(Happening::Wait),
    ]
}

impl Manager {
    fn happen(&mut self, happening: Happening) {
        let picked = |manager: &Self, index: Index| {
            let running = &manager.running;
            (!running.is_empty()).then(|| running[index.index(running.len())].address)
        };
        match happening {
            Happening::Configure(address, info) => self.configure(address, info),
            Happening::Demand(count) => self.demand(count),
            Happening::Radio(radio, state) => self.set_radio(&radio, state),
            Happening::Default(radio) => self.make_default(radio.as_ref()),
            Happening::Request(address, info) => {
                self.request(address, info);
            }
            Happening::Report(session, status) => {
                if let Some(address) = picked(self, session) {
                    self.report(address, status);
                }
            }
            Happening::End(session) => {
                if let Some(address) = picked(self, session) {
                    self.end(address);
                }
            }
            Happening::MarkerUpdate(address, problem) => {
                self.plan.marker_updated(address, answered(1, problem));
            }
            Happening::Hear(radio, addresses) => self.hear(&radio, &addresses),
            Happening::Usb(address, patch) => self.plan.seen_on_usb(address, version(patch)),
            Happening::Wait(seconds) => self.now += Duration::from_secs(seconds),
        }
    }

    /// What must hold whenever nothing is left to do.
    fn check_settled(&mut self) {
        for (address, info) in self.configured.clone() {
            match self.session(address) {
                Some(session) if session.kind == Kind::Resident => {
                    assert_eq!(session.ty, info.ty);
                    assert_eq!(Some(&session.radio), self.plan.route(&info.radio));
                }
                // The others end by themselves.
                Some(_) => {}
                None => assert_eq!(self.plan.usable_radio(&info.radio), None),
            }
        }
        for session in &self.running {
            let known = self.configured.contains_key(&session.address);
            assert!(known || session.kind != Kind::Resident);
            assert!(self.plan.radios[&session.radio].available);
        }
        let running: BTreeSet<_> = self.running.iter().filter_map(|s| s.request).collect();
        assert_eq!(
            self.waiting, running,
            "every request runs or got its answer"
        );
        let (radios, map) = self.plan.published();
        let published: BTreeSet<_> = map.keys().collect();
        assert_eq!(published, self.configured.keys().collect());
        for link in radios.iter().flat_map(|radio| &radio.connections) {
            use AccessoryConnectionState as State;
            let troubled = matches!(link.state, State::Failed | State::RadioUnavailable);
            assert_eq!(link.problem.is_some(), troubled, "{link:?}");
        }
    }
}

proptest! {
    /// [`Manager`] checks every step on the way.
    #[test]
    fn whatever_happens_every_accessory_ends_up_with_the_right_session(
        happenings in prop::collection::vec((happening(), any::<bool>()), 1..60),
    ) {
        let mut manager = Manager::new([(A, mag()), (B, board())]);
        for (happening, settles) in happenings {
            manager.happen(happening);
            if settles {
                manager.settle();
                manager.check_settled();
            } else {
                manager.run();
            }
        }
        manager.settle();
        manager.check_settled();
    }
}
