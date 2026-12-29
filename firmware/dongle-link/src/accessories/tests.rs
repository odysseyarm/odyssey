use std::collections::BTreeMap;
use std::vec::Vec;

use odyssey_protocol::accessory::TOTAL_CAPACITY;
use odyssey_protocol::v1::MAX_DEVICES;
use proptest::prelude::*;

use super::*;

const BOARD: Address = [1; 6];
const MAGAZINE: Address = [2; 6];

const fn ticket(id: u32) -> Ticket {
    Ticket { id, generation: 0 }
}

fn connecting() -> (Accessories, usize) {
    let mut accessories = Accessories::new();
    let slot = accessories.connect(BOARD, Profile::MarkerControlBoard, ticket(1));
    (accessories, slot.expect("every slot is free"))
}

fn connected() -> (Accessories, usize) {
    let (mut accessories, slot) = connecting();
    accessories.connected(slot);
    (accessories, slot)
}

#[test]
fn accessories_never_take_the_place_of_a_tracker() {
    let mut accessories = Accessories::new();
    for (slot, address) in (0..ACCESSORY_CAPACITY).zip(1..) {
        let taken = accessories.connect([address; 6], Profile::DryFireMag, ticket(0));
        assert_eq!(taken, Ok(slot));
    }
    let mut connect = |address| accessories.connect([address; 6], Profile::MantisX, ticket(0));
    assert_eq!(connect(1), Err(Error::Busy));
    assert_eq!(connect(99), Err(Error::Capacity));

    assert_eq!(accessories.closing(1), Some(ticket(0)));
    assert_eq!(accessories.closed(1), None);
    let taken = accessories.connect([99; 6], Profile::MantisX, ticket(0));
    assert_eq!(taken, Ok(1));
    assert_eq!(accessories.count(), (0, ACCESSORY_CAPACITY));
    assert_eq!(TOTAL_CAPACITY - ACCESSORY_CAPACITY, MAX_DEVICES);
}

#[test]
fn a_board_takes_commands_only_while_it_is_connected() {
    let (mut accessories, slot) = connecting();
    assert_eq!(accessories.marker_board(BOARD), Err(Error::NotConnected));
    accessories.connected(slot);
    assert_eq!(accessories.marker_board(BOARD), Ok(slot));
    assert_eq!(accessories.disconnect(BOARD, ticket(2)), Ok(slot));
    assert_eq!(accessories.marker_board(BOARD), Err(Error::NotConnected));

    let (mut accessories, slot) = connected();
    accessories.closing(slot);
    assert_eq!(accessories.marker_board(BOARD), Err(Error::NotConnected));
}

#[test]
fn only_marker_boards_take_commands() {
    let mut accessories = Accessories::new();
    let slot = accessories.connect(MAGAZINE, Profile::DryFireMag, ticket(1));
    accessories.connected(slot.expect("every slot is free"));
    assert_eq!(
        accessories.marker_board(MAGAZINE),
        Err(Error::InvalidProfile)
    );
    assert_eq!(accessories.marker_board(BOARD), Err(Error::NotConnected));
}

#[test]
fn a_connection_that_fails_answers_the_request_once() {
    let (mut accessories, slot) = connecting();
    assert_eq!(accessories.closing(slot), Some(ticket(1)));
    assert_eq!(accessories.closing(slot), None);
    assert_eq!(accessories.closed(slot), None);
    assert_eq!(accessories, Accessories::new());

    let (mut accessories, slot) = connected();
    assert_eq!(accessories.closing(slot), None, "it had its answer");
}

#[test]
fn disconnecting_a_board_that_still_connects_answers_both_requests() {
    let (mut accessories, slot) = connecting();
    assert_eq!(accessories.disconnect(BOARD, ticket(2)), Ok(slot));
    accessories.connected(slot);
    assert!(!accessories.is_connecting(slot));
    assert_eq!(accessories.marker_board(BOARD), Err(Error::NotConnected));
    assert_eq!(accessories.closing(slot), Some(ticket(1)));
    assert_eq!(accessories.closed(slot), Some(ticket(2)));
    assert_eq!(accessories.closed(slot), None);
    assert_eq!(accessories, Accessories::new());
}

#[test]
fn one_request_to_disconnect_waits_at_a_time() {
    let (mut accessories, slot) = connected();
    assert_eq!(
        accessories.disconnect(MAGAZINE, ticket(2)),
        Err(Error::NotConnected)
    );
    assert_eq!(accessories.disconnect(BOARD, ticket(2)), Ok(slot));
    assert_eq!(accessories.disconnect(BOARD, ticket(3)), Err(Error::Busy));
}

/// The answer to the first one can wait for room in the queue.
#[test]
fn the_slot_stays_taken_until_the_last_request_to_disconnect_is_answered() {
    let (mut accessories, slot) = connected();
    accessories.closing(slot);
    assert_eq!(accessories.disconnect(BOARD, ticket(2)), Ok(slot));
    assert_eq!(accessories.closed(slot), Some(ticket(2)));
    assert_eq!(accessories.disconnect(BOARD, ticket(3)), Ok(slot));
    let again = accessories.connect(BOARD, Profile::MarkerControlBoard, ticket(4));
    assert_eq!(again, Err(Error::Busy));
    assert_eq!(accessories.closed(slot), Some(ticket(3)));
    assert_eq!(accessories.closed(slot), None);
    assert_eq!(accessories, Accessories::new());
}

#[test]
fn a_host_that_is_gone_gets_no_answer() {
    let (mut accessories, slot) = connecting();
    accessories.usb_lost();
    accessories.connected(slot);
    assert_eq!(accessories.count(), (0, 0));
    assert_eq!(accessories.closing(slot), None);
    assert_eq!(accessories.closed(slot), None);

    let (mut accessories, slot) = connected();
    assert_eq!(accessories.disconnect(BOARD, ticket(2)), Ok(slot));
    accessories.usb_lost();
    assert_eq!(accessories.closing(slot), None);
    assert_eq!(accessories.closed(slot), None);
}

#[derive(Clone, Copy, Debug)]
enum Happening {
    Connect(u8),
    Disconnect(u8),
    Command(u8),
    /// The next step of the task that has this slot.
    Step(usize),
    LinkLost(usize),
    UsbLost,
}

fn happening() -> impl Strategy<Value = Happening> {
    // One more than there are slots, so that they run out.
    let address = 0..=u8::try_from(ACCESSORY_CAPACITY).expect("there are few");
    let slot = 0..ACCESSORY_CAPACITY;
    prop_oneof![
        4 => address.clone().prop_map(Happening::Connect),
        3 => address.clone().prop_map(Happening::Disconnect),
        2 => address.prop_map(Happening::Command),
        8 => slot.clone().prop_map(Happening::Step),
        2 => slot.prop_map(Happening::LinkLost),
        1 => Just(Happening::UsbLost),
    ]
}

/// What the task of a slot does next.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Task {
    Connect,
    Wait,
    /// Closes the link, and then answers this request.
    Close(Option<Ticket>),
    /// Answers requests to disconnect, and leaves.
    Leave,
}

/// Plays the tasks of the dongle and a host that counts its answers.
#[derive(Default)]
struct Dongle {
    accessories: Accessories,
    tasks: [Option<(Address, Task)>; ACCESSORY_CAPACITY],
    stop: [bool; ACCESSORY_CAPACITY],
    generation: u32,
    next_id: u32,
    /// Requests of this host without an answer.
    open: BTreeMap<u32, Address>,
}

impl Dongle {
    fn ask(&mut self, address: Address) -> Ticket {
        self.next_id += 1;
        self.open.insert(self.next_id, address);
        Ticket {
            id: self.next_id,
            generation: self.generation,
        }
    }

    fn answer(&mut self, ticket: Ticket) {
        assert_eq!(ticket.generation, self.generation, "that host is gone");
        assert!(self.open.remove(&ticket.id).is_some(), "answered twice");
    }

    fn happens(&mut self, happening: Happening) {
        match happening {
            Happening::Connect(address) => {
                let address = [address; 6];
                let ticket = self.ask(address);
                let used = self.tasks.iter().flatten().any(|task| task.0 == address);
                let full = self.tasks.iter().all(Option::is_some);
                match self
                    .accessories
                    .connect(address, Profile::MarkerControlBoard, ticket)
                {
                    Ok(slot) => {
                        assert!(!used, "an accessory has two links");
                        let before = self.tasks[slot].replace((address, Task::Connect));
                        assert_eq!(before, None, "the slot was in use");
                        self.stop[slot] = false;
                    }
                    Err(error) => {
                        assert!(used || full);
                        assert_eq!(error, if used { Error::Busy } else { Error::Capacity });
                        self.answer(ticket);
                    }
                }
            }
            Happening::Disconnect(address) => {
                let address = [address; 6];
                let ticket = self.ask(address);
                match self.accessories.disconnect(address, ticket) {
                    Ok(slot) => {
                        assert_eq!(self.tasks[slot].map(|task| task.0), Some(address));
                        self.stop[slot] = true;
                    }
                    Err(_) => self.answer(ticket),
                }
            }
            Happening::Command(address) => {
                let address = [address; 6];
                let slot = self
                    .tasks
                    .iter()
                    .position(|task| *task == Some((address, Task::Wait)))
                    .filter(|slot| !self.stop[*slot]);
                assert_eq!(
                    self.accessories.marker_board(address),
                    slot.ok_or(Error::NotConnected),
                    "a command would get lost, or a connected board gets none"
                );
            }
            Happening::Step(slot) => self.step(slot, false),
            Happening::LinkLost(slot) => self.step(slot, true),
            Happening::UsbLost => {
                self.accessories.usb_lost();
                self.stop = [true; ACCESSORY_CAPACITY];
                self.generation += 1;
                self.open.clear();
            }
        }
    }

    fn step(&mut self, slot: usize, link_lost: bool) {
        let Some((address, task)) = self.tasks[slot] else {
            return;
        };
        let next = match task {
            Task::Connect | Task::Wait if self.stop[slot] || link_lost => {
                Some(Task::Close(self.accessories.closing(slot)))
            }
            Task::Connect => {
                assert!(self.accessories.is_connecting(slot));
                let (&id, _) = self
                    .open
                    .iter()
                    .find(|(_, asked)| **asked == address)
                    .expect("the host waits for this");
                self.open.remove(&id);
                self.accessories.connected(slot);
                Some(Task::Wait)
            }
            Task::Wait => Some(Task::Wait),
            Task::Close(connect) => {
                // The USB connection can end while the link closes, and then the answer is dropped.
                if let Some(ticket) = connect.filter(|t| t.generation == self.generation) {
                    self.answer(ticket);
                }
                Some(Task::Leave)
            }
            Task::Leave => self.accessories.closed(slot).map(|ticket| {
                self.answer(ticket);
                Task::Leave
            }),
        };
        self.tasks[slot] = next.map(|task| (address, task));
    }
}

proptest! {
    #[test]
    fn every_request_gets_one_answer_and_every_accessory_one_link(
        happenings in prop::collection::vec(happening(), 1..80),
    ) {
        let mut dongle = Dongle::default();
        for happening in happenings {
            dongle.happens(happening);
            let tasks: Vec<_> = dongle.tasks.iter().flatten().map(|task| task.1).collect();
            let waiting = tasks.iter().filter(|task| **task == Task::Wait).count();
            prop_assert!(dongle.accessories.count().0 <= waiting);
        }
        for slot in 0..ACCESSORY_CAPACITY {
            for _ in 0..4 {
                dongle.step(slot, true);
            }
        }
        prop_assert!(dongle.open.is_empty(), "no answer: {:?}", dongle.open);
        prop_assert_eq!(dongle.accessories, Accessories::new());
    }
}
