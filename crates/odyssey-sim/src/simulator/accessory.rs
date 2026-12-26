//! Simulated BLE accessories: marker boards, `DryFireMag` magazines and `MantisX` sensors.
//!
//! An [`Accessory`] advertises while it is in range and not connected. A dongle connects to it
//! and drives it as the dongle firmware does, through [`Dongle::accessory`] and
//! [`Dongle::marker_ota`].

use std::collections::BTreeMap;

use odyssey_protocol::accessory::{
    ACCESSORY_CAPACITY, BOND_CAPACITY, Capabilities, Command, Completion, Error, Event, Profile,
    Reply, Request, TOTAL_CAPACITY,
};
use odyssey_protocol::marker_control::{ENROLLMENT_SECONDS, LEASE_MILLIS, Mode};
use odyssey_protocol::ota::{self, Code, Status};
use odyssey_protocol::v1::{
    DongleToHost, Error as WireError, MAX_DEVICES, MAX_OTA_FRAME, MarkerOtaExchange, MarkerOtaReply,
};
use odyssey_protocol::{FirmwareVersion, List};

use super::dongle::Dongle;
use super::{AccessoryKind, AccessoryState, SimError, Uuid};

pub(crate) type Accessories = BTreeMap<Uuid, Accessory>;

/// How often an accessory in range reaches a scanning dongle.
pub(crate) const ADVERTISE_MS: u64 = 1000;

const MARKER_FIRMWARE: FirmwareVersion = FirmwareVersion::Stable { core: [0, 1, 3] };

/// One session between a dongle and its host. A new host endpoint starts a new one, which
/// closes the accessory links of the last.
pub(crate) type HostSession = (Uuid, u64);

pub(crate) struct Accessory {
    pub(crate) uuid: Uuid,
    pub(crate) kind: AccessoryKind,
    pub(crate) in_range: bool,
    /// The dongle session that holds the connection.
    link: Option<HostSession>,
    /// The dongle a marker board is bonded with. A board keeps one bond.
    owner: Option<Uuid>,
    /// End of a marker board's pairing window.
    pairing_deadline: Option<u64>,
    mode: Mode,
    /// End of the demand lease that lights a board in [`Mode::Auto`].
    demand_deadline: Option<u64>,
}

impl Accessory {
    pub(crate) const fn new(uuid: Uuid, kind: AccessoryKind) -> Self {
        Self {
            uuid,
            kind,
            in_range: true,
            link: None,
            owner: None,
            pairing_deadline: None,
            mode: Mode::Auto,
            demand_deadline: None,
        }
    }

    const fn profile(&self) -> Profile {
        match self.kind {
            AccessoryKind::MarkerBoard => Profile::MarkerControlBoard,
            AccessoryKind::DryFireMag => Profile::DryFireMag,
            AccessoryKind::MantisX => Profile::MantisX,
        }
    }

    const fn name(&self) -> &'static str {
        match self.kind {
            AccessoryKind::MarkerBoard => "Odyssey Marker",
            AccessoryKind::DryFireMag => "DryFireMag",
            AccessoryKind::MantisX => "MantisX",
        }
    }

    fn pairing_seconds(&self, now_ms: u64) -> u8 {
        let left = self
            .pairing_deadline
            .map_or(0, |deadline| deadline.saturating_sub(now_ms));
        u8::try_from(left.div_ceil(1000)).unwrap_or(u8::MAX)
    }

    fn lit(&self) -> bool {
        match self.mode {
            Mode::Auto => self.demand_deadline.is_some(),
            Mode::Off => false,
            Mode::On => true,
        }
    }

    pub(crate) fn write(&self, state: &mut AccessoryState, now_ms: u64) {
        state.uuid = self.uuid;
        state.kind = self.kind;
        state.in_range = self.in_range;
        state.dongle = self.link.map(|(dongle, _)| dongle);
        state.owner = self.owner;
        state.pairing_seconds = self.pairing_seconds(now_ms);
        state.lit = self.lit();
    }

    /// Opens a marker board's pairing window, as holding its power button does.
    pub(crate) fn open_pairing(&mut self, now_ms: u64) -> Result<(), SimError> {
        if self.kind != AccessoryKind::MarkerBoard {
            return Err(SimError::InvalidInput(
                "only a marker board has a pairing window",
            ));
        }
        self.pairing_deadline =
            Some(now_ms.saturating_add(u64::from(ENROLLMENT_SECONDS).saturating_mul(1000)));
        Ok(())
    }

    /// What the accessory notifies its host of when it feels a shot.
    pub(crate) fn shot(&self) -> Result<Event, SimError> {
        let data: &[u8] = match self.kind {
            AccessoryKind::MarkerBoard => {
                return Err(SimError::InvalidInput("a marker board reports no shots"));
            }
            AccessoryKind::DryFireMag => b"shot",
            AccessoryKind::MantisX => &[odyssey_protocol::accessory::MANTIS_SHOT_MARKER],
        };
        if self.link.is_none() {
            return Err(SimError::InvalidInput("the accessory is not connected"));
        }
        Ok(Event::Notification {
            address: self.uuid,
            profile: self.profile(),
            data: list(data),
        })
    }

    /// Closes the connection. The board goes dark until a host asks again.
    pub(crate) fn unlink(&mut self) -> Option<Uuid> {
        self.demand_deadline = None;
        self.link.take().map(|(dongle, _)| dongle)
    }

    pub(crate) const fn session(&self) -> Option<HostSession> {
        self.link
    }

    pub(crate) fn advance(&mut self, now_ms: u64) {
        for deadline in [&mut self.pairing_deadline, &mut self.demand_deadline] {
            if deadline.is_some_and(|deadline| deadline <= now_ms) {
                *deadline = None;
            }
        }
    }
}

fn list<const N: usize>(bytes: &[u8]) -> List<u8, N> {
    let mut list = List::default();
    // Names and shot payloads are constants well under the wire limits.
    let _ = list.0.extend_from_slice(bytes);
    list
}

/// What a dongle tells its host when an accessory drops, in firmware order.
pub(crate) fn dropped(address: Uuid) -> [DongleToHost; 2] {
    [
        Event::Error {
            address,
            error: Error::Disconnected,
        },
        Event::Disconnected { address },
    ]
    .map(DongleToHost::AccessoryEvent)
}

impl Dongle {
    fn linked<'a>(
        &self,
        accessories: &'a mut Accessories,
        address: Uuid,
    ) -> Option<&'a mut Accessory> {
        let session = self.session();
        accessories
            .get_mut(&address)
            .filter(|accessory| accessory.link == Some(session))
    }

    fn linked_marker<'a>(
        &self,
        accessories: &'a mut Accessories,
        address: Uuid,
    ) -> Result<&'a mut Accessory, Error> {
        let accessory = self
            .linked(accessories, address)
            .ok_or(Error::NotConnected)?;
        if accessory.kind == AccessoryKind::MarkerBoard {
            Ok(accessory)
        } else {
            Err(Error::InvalidProfile)
        }
    }

    /// What a scanning dongle reports about every accessory it hears.
    pub(crate) fn advertisements(
        accessories: &Accessories,
        now_ms: u64,
    ) -> impl Iterator<Item = DongleToHost> {
        accessories
            .values()
            .filter(|accessory| accessory.in_range && accessory.link.is_none())
            .flat_map(move |accessory| {
                let address = accessory.uuid;
                let discovered = Event::Discovered {
                    address,
                    profile: accessory.profile(),
                    name: list(accessory.name().as_bytes()),
                };
                let window =
                    (accessory.kind == AccessoryKind::MarkerBoard).then(|| Event::PairingWindow {
                        address,
                        seconds_remaining: accessory.pairing_seconds(now_ms),
                    });
                std::iter::once(discovered).chain(window)
            })
            .map(DongleToHost::AccessoryEvent)
    }

    /// Runs one accessory request and returns everything it makes the dongle send.
    pub(crate) fn accessory(
        &mut self,
        request: Request,
        accessories: &mut Accessories,
        now_ms: u64,
    ) -> Vec<DongleToHost> {
        let mut messages = Vec::new();
        let result = self.accessory_command(request.command, accessories, now_ms, &mut messages);
        let completion = DongleToHost::AccessoryCompletion(Completion {
            id: request.id,
            result,
        });
        // The firmware completes a disconnect once the link is down, and every other command
        // before the events that follow from it.
        let at = if matches!(request.command, Command::Disconnect { .. }) {
            messages.len()
        } else {
            0
        };
        messages.insert(at, completion);
        messages
    }

    fn accessory_command(
        &mut self,
        command: Command,
        accessories: &mut Accessories,
        now_ms: u64,
        events: &mut Vec<DongleToHost>,
    ) -> Result<Reply, Error> {
        let session = self.session();
        let links = accessories
            .values()
            .filter(|accessory| accessory.link == Some(session))
            .count();
        match command {
            Command::Capabilities() => {
                return Ok(Reply::Capabilities(Capabilities {
                    total_capacity: TOTAL_CAPACITY as u8,
                    tracker_capacity: MAX_DEVICES as u8,
                    accessory_capacity: ACCESSORY_CAPACITY as u8,
                    connected_trackers: self.connected.len() as u8,
                    connected_accessories: links as u8,
                    connecting_accessories: 0,
                }));
            }
            Command::Scan { enabled } => {
                self.next_advertisement = enabled.then(|| now_ms.saturating_add(ADVERTISE_MS));
                if enabled {
                    events.extend(Self::advertisements(accessories, now_ms));
                }
            }
            Command::Connect {
                address,
                profile,
                enroll,
            } => {
                let accessory = accessories
                    .get_mut(&address)
                    .filter(|accessory| accessory.in_range)
                    .ok_or(Error::UnknownPeer)?;
                if accessory.profile() != profile {
                    return Err(Error::InvalidProfile);
                }
                match accessory.link {
                    Some(link) if link == session => return Err(Error::Busy),
                    // A connected accessory does not advertise to other dongles.
                    Some(_) => return Err(Error::UnknownPeer),
                    None => {}
                }
                if links >= ACCESSORY_CAPACITY {
                    return Err(Error::Capacity);
                }
                if accessory.kind == AccessoryKind::MarkerBoard {
                    if enroll && accessory.pairing_deadline.take().is_some() {
                        // The board saves its new owner before the dongle saves the board.
                        accessory.owner = Some(self.uuid);
                        self.pair_board(address)?;
                    } else if enroll
                        || accessory.owner != Some(self.uuid)
                        || !self.boards.contains(&address)
                    {
                        return Err(Error::Security);
                    }
                }
                accessory.link = Some(session);
                events.push(DongleToHost::AccessoryEvent(Event::Connected {
                    address,
                    profile,
                }));
            }
            Command::Disconnect { address } => {
                self.linked(accessories, address)
                    .ok_or(Error::NotConnected)?
                    .unlink();
                events.extend(dropped(address));
            }
            Command::MarkerDemand { address, active } => {
                let marker = self.linked_marker(accessories, address)?;
                marker.demand_deadline = active.then(|| now_ms.saturating_add(LEASE_MILLIS));
            }
            Command::MarkerMode { address, mode } => {
                let marker = self.linked_marker(accessories, address)?;
                marker.mode = mode;
                // A board never revives a demand from before the mode changed.
                marker.demand_deadline = None;
            }
        }
        Ok(Reply::Done())
    }

    fn pair_board(&mut self, board: Uuid) -> Result<(), Error> {
        self.boards.retain(|paired| *paired != board);
        if self.boards.len() >= BOND_CAPACITY {
            return Err(Error::BondStorage);
        }
        self.boards.push(board);
        Ok(())
    }

    /// Answers a marker board update frame. The board reports its firmware but takes no image,
    /// so a host stops before it sends one.
    pub(crate) fn marker_ota(
        &self,
        request: &MarkerOtaExchange,
        accessories: &mut Accessories,
    ) -> Result<MarkerOtaReply, WireError> {
        self.linked_marker(accessories, request.address)
            .map_err(|_unavailable| WireError::InvalidArgument)?;
        let error = match ota::Request::decode(&request.frame) {
            Ok(ota::Request::Query) => Code::Ok,
            Ok(_) => Code::Unsupported,
            Err(code) => code,
        };
        let status = Status {
            error,
            app_slot: 0,
            supported: 0,
            staged: 0,
            receiving: None,
            offset: 0,
        };
        Ok(MarkerOtaReply {
            status: Some(status.encode()),
            max_frame: MAX_OTA_FRAME as u16,
            firmware_version: MARKER_FIRMWARE,
        })
    }
}
