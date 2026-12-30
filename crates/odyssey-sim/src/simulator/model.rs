//! The simulator's state: every unit and dongle, the shared world and the clock.
//!
//! [`Model`] applies [`Command`]s, routes host transfers to units and dongles, settles pairing
//! and BLE links between them, and writes the [`Snapshot`] observers see.

use std::collections::BTreeMap;

use odyssey_protocol::DeviceName;
use odyssey_protocol::control::BondEntry;
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::{
    BondedDevice, Channel, DongleToHost, Error, HostToDongle, PairingError, PairingResult,
};
use tokio::sync::{broadcast, mpsc};

use super::accessory::{self, Accessories, Accessory};
use super::dongle::{Bond, Dongle};
use super::unit::{Io, Unit};
use super::world::World;
use super::{
    AccessoryKind, Command, DONGLE_UUID, STEP_MS, SensorModel, SimError, Snapshot, Target,
    UNIT_UUID, Uuid, accessory_uuid, is_simulated,
};
use crate::dataset::ScenePose;

const MAX_UNITS: usize = 32;
/// Most dongles that can exist at once.
pub const MAX_DONGLES: usize = 8;
const MAX_ACCESSORIES: usize = 16;
const BOND_KEY: [u8; 16] = [0x53; 16];

pub(crate) struct Errors {
    sender: broadcast::Sender<SimError>,
    last: Option<String>,
}

impl Errors {
    pub(crate) fn report(&mut self, error: SimError) {
        self.last = Some(error.to_string());
        let _ = self.sender.send(error);
    }

    pub(crate) fn unsupported(&mut self, request: impl std::fmt::Debug) {
        self.report(SimError::Unsupported(format!("{request:?}")));
    }
}

pub(crate) fn send<T>(sender: Option<&mpsc::Sender<T>>, message: T) -> Result<(), SimError> {
    match sender {
        Some(sender) => sender.try_send(message).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => SimError::Backpressure("host stopped reading"),
            mpsc::error::TrySendError::Closed(_) => SimError::Stopped,
        }),
        None => Ok(()),
    }
}

pub(crate) struct Model {
    pub(crate) time_ms: u64,
    pub(crate) units: BTreeMap<Uuid, Unit>,
    pub(crate) dongles: BTreeMap<Uuid, Dongle>,
    pub(crate) accessories: Accessories,
    world: World,
    sensor: SensorModel,
    pub(crate) errors: Errors,
}

impl Model {
    pub(crate) fn new(errors: broadcast::Sender<SimError>, sensor_model: SensorModel) -> Self {
        let world = World::synthetic();
        Self {
            time_ms: 0,
            units: BTreeMap::from([(UNIT_UUID, Unit::new(UNIT_UUID, sensor_model, &world))]),
            dongles: BTreeMap::from([(DONGLE_UUID, Dongle::new(DONGLE_UUID))]),
            accessories: (0..)
                .map(accessory_uuid)
                .zip([
                    AccessoryKind::MarkerBoard,
                    AccessoryKind::DryFireMag,
                    AccessoryKind::MantisX,
                ])
                .map(|(uuid, kind)| (uuid, Accessory::new(uuid, kind)))
                .collect(),
            world,
            sensor: sensor_model,
            errors: Errors {
                sender: errors,
                last: None,
            },
        }
    }

    pub(crate) fn publish(&self, snapshot: &mut Snapshot) {
        snapshot.time_ms = self.time_ms;
        snapshot
            .units
            .resize_with(self.units.len(), Default::default);
        for (state, unit) in snapshot.units.iter_mut().zip(self.units.values()) {
            unit.write(state);
        }
        snapshot
            .dongles
            .resize_with(self.dongles.len(), Default::default);
        for (state, dongle) in snapshot.dongles.iter_mut().zip(self.dongles.values()) {
            dongle.write(state);
        }
        snapshot
            .accessories
            .resize_with(self.accessories.len(), Default::default);
        for (state, accessory) in snapshot
            .accessories
            .iter_mut()
            .zip(self.accessories.values())
        {
            accessory.write(state, self.time_ms);
        }
        snapshot.last_error.clone_from(&self.errors.last);
    }

    fn with_unit<R>(
        &mut self,
        uuid: Uuid,
        action: impl FnOnce(&mut Unit, &mut Io<'_>) -> R,
    ) -> Option<R> {
        let unit = self.units.get_mut(&uuid)?;
        let mut io = Io {
            now_ms: self.time_ms,
            ble: unit
                .link
                .and_then(|dongle| self.dongles.get(&dongle))
                .and_then(|dongle| dongle.mux.as_ref()),
            world: &self.world,
            errors: &mut self.errors,
        };
        Some(action(unit, &mut io))
    }

    /// The unit with this Bluetooth address.
    fn unit_at(&self, address: Uuid) -> Option<Uuid> {
        self.units
            .values()
            .find(|unit| unit.address() == address)
            .map(|unit| unit.uuid)
    }

    fn unit_id(&self, target: Target) -> Result<Uuid, SimError> {
        target
            .unit
            .or_else(|| self.units.keys().next().copied())
            .filter(|uuid| self.units.contains_key(uuid))
            .ok_or(SimError::InvalidInput("no such unit"))
    }

    fn dongle_id(&self, target: Target) -> Result<Uuid, SimError> {
        target
            .dongle
            .or_else(|| self.dongles.keys().next().copied())
            .filter(|uuid| self.dongles.contains_key(uuid))
            .ok_or(SimError::InvalidInput("no such dongle"))
    }

    fn on_unit<R>(
        &mut self,
        target: Target,
        action: impl FnOnce(&mut Unit, &mut Io<'_>) -> R,
    ) -> Result<R, SimError> {
        let uuid = self.unit_id(target)?;
        self.with_unit(uuid, action)
            .ok_or(SimError::InvalidInput("no such unit"))
    }

    fn check_new(&self, uuid: Uuid) -> Result<(), SimError> {
        if !is_simulated(&uuid) {
            return Err(SimError::InvalidInput(
                "a simulated address starts with 53494d",
            ));
        }
        if self.units.contains_key(&uuid)
            || self.dongles.contains_key(&uuid)
            || self.accessories.contains_key(&uuid)
        {
            return Err(SimError::InvalidInput("the address is already in use"));
        }
        Ok(())
    }

    fn accessory_mut(&mut self, uuid: Uuid) -> Result<&mut Accessory, SimError> {
        self.accessories
            .get_mut(&uuid)
            .ok_or(SimError::InvalidInput("no such accessory"))
    }

    /// Drops the accessory's connection, if it has one, and tells the dongle's host.
    fn drop_accessory(&mut self, uuid: Uuid) {
        let dongle = self.accessories.get_mut(&uuid).and_then(Accessory::unlink);
        if let Some(dongle) = dongle.and_then(|dongle| self.dongles.get(&dongle)) {
            for message in accessory::dropped(uuid) {
                dongle.emit(&message, &mut self.errors);
            }
        }
    }

    /// A transfer the host sent over the unit's USB endpoint.
    pub(crate) fn unit_transfer(&mut self, uuid: Uuid, bytes: &[u8]) {
        self.with_unit(uuid, |unit, io| unit.transfer(bytes, unit.usb_link(), io));
        self.reconcile();
    }

    /// A transfer the host sent to the dongle. `Relay` messages go on to the unit they name.
    pub(crate) fn mux_transfer(&mut self, uuid: Uuid, bytes: &[u8]) {
        for item in Reader::<HostToDongle>::new(Channel::Control, bytes) {
            let Some(dongle) = self.dongles.get_mut(&uuid) else {
                return;
            };
            if !dongle.plugged || dongle.interface_protocol == 0 {
                return;
            }
            match item {
                Item::Message(HostToDongle::Request { id, body }) => {
                    dongle.request(
                        id,
                        body,
                        &mut self.accessories,
                        self.time_ms,
                        &mut self.errors,
                    );
                }
                Item::Message(HostToDongle::Relay {
                    unit,
                    channel,
                    bytes,
                }) if dongle.access.relays(&bytes)
                    && channel == Channel::Control
                    && dongle.connected.contains(&unit) =>
                {
                    if let Some(uuid) = self.unit_at(unit) {
                        self.with_unit(uuid, |unit, io| unit.transfer(&bytes, unit.ble_link(), io));
                    }
                }
                Item::Message(HostToDongle::Relay { unit, channel, .. }) => {
                    self.errors.unsupported(("relay", unit, channel));
                }
                Item::Undecodable(id) => dongle.emit(
                    &DongleToHost::Response {
                        id,
                        key: odyssey_protocol::v1::rpc::ERROR_KEY,
                        result: Err(Error::Unsupported),
                    },
                    &mut self.errors,
                ),
                Item::Unknown(tag) => self.errors.unsupported(("unknown dongle message", tag)),
                Item::Malformed(_) => self
                    .errors
                    .report(SimError::InvalidInput("malformed dongle message")),
            }
        }
        self.reconcile();
    }

    pub(crate) fn command(&mut self, target: Target, command: Command) -> Result<(), SimError> {
        let result = self.apply(target, command);
        self.reconcile();
        result
    }

    fn apply(&mut self, target: Target, command: Command) -> Result<(), SimError> {
        match command {
            Command::AddUnit { uuid } => {
                self.check_new(uuid)?;
                if self.units.len() >= MAX_UNITS {
                    return Err(SimError::InvalidInput("too many units"));
                }
                self.units
                    .insert(uuid, Unit::new(uuid, self.sensor, &self.world));
            }
            Command::RemoveUnit { uuid } => {
                self.units
                    .remove(&uuid)
                    .ok_or(SimError::InvalidInput("no such unit"))?;
            }
            Command::AddDongle { uuid } => {
                self.check_new(uuid)?;
                if self.dongles.len() >= MAX_DONGLES {
                    return Err(SimError::InvalidInput("too many dongles"));
                }
                self.dongles.insert(uuid, Dongle::new(uuid));
            }
            Command::RemoveDongle { uuid } => {
                self.dongles
                    .remove(&uuid)
                    .ok_or(SimError::InvalidInput("no such dongle"))?;
            }
            Command::AddAccessory { uuid, kind } => {
                self.check_new(uuid)?;
                if self.accessories.len() >= MAX_ACCESSORIES {
                    return Err(SimError::InvalidInput("too many accessories"));
                }
                self.accessories.insert(uuid, Accessory::new(uuid, kind));
            }
            Command::RemoveAccessory { uuid } => {
                self.accessory_mut(uuid)?;
                self.drop_accessory(uuid);
                self.accessories.remove(&uuid);
            }
            Command::AccessoryRange { uuid, in_range } => {
                self.accessory_mut(uuid)?.in_range = in_range;
                if !in_range {
                    self.drop_accessory(uuid);
                }
            }
            Command::AccessoryShot { uuid } => {
                let accessory = self.accessory_mut(uuid)?;
                let (event, link) = (accessory.shot()?, accessory.session());
                if let Some(dongle) = link.and_then(|(dongle, _)| self.dongles.get(&dongle)) {
                    dongle.emit(&DongleToHost::AccessoryEvent(event), &mut self.errors);
                }
            }
            Command::MarkerPairing { uuid } => {
                let now_ms = self.time_ms;
                self.accessory_mut(uuid)?.open_pairing(now_ms)?;
            }
            Command::UnitUsb { plugged } => {
                self.on_unit(target, |unit, _| unit.set_plugged(plugged))?;
            }
            Command::DongleUsb { plugged } => {
                let uuid = self.dongle_id(target)?;
                if let Some(dongle) = self.dongles.get_mut(&uuid) {
                    dongle.set_plugged(plugged);
                }
            }
            Command::UnitInterfaceProtocol { protocol } => {
                self.on_unit(target, |unit, _| unit.set_interface_protocol(protocol))?;
            }
            Command::DongleInterfaceProtocol { protocol } => {
                let uuid = self.dongle_id(target)?;
                if let Some(dongle) = self.dongles.get_mut(&uuid) {
                    dongle.set_interface_protocol(protocol);
                }
            }
            Command::UnitProtocol { protocol } => {
                self.on_unit(target, |unit, _| unit.set_protocol(protocol))?;
            }
            Command::DongleProtocol { protocol } => {
                let uuid = self.dongle_id(target)?;
                if let Some(dongle) = self.dongles.get_mut(&uuid) {
                    dongle.set_protocol(protocol);
                }
            }
            Command::BleRange { in_range } => {
                self.on_unit(target, |unit, _| unit.in_range = in_range)?;
            }
            Command::Pair { timeout_ms } => {
                if timeout_ms == 0 {
                    return Err(SimError::InvalidInput("pairing timeout must be positive"));
                }
                let (unit, dongle) = (self.unit_id(target)?, self.dongle_id(target)?);
                let deadline = Some(self.time_ms.saturating_add(u64::from(timeout_ms)));
                if let Some(unit) = self.units.get_mut(&unit) {
                    unit.pairing_deadline = deadline;
                }
                if let Some(dongle) = self.dongles.get_mut(&dongle) {
                    dongle.pairing_deadline = deadline;
                }
            }
            Command::CancelPairing => {
                let (unit, dongle) = (self.unit_id(target)?, self.dongle_id(target)?);
                if let Some(unit) = self.units.get_mut(&unit) {
                    unit.cancel_pairing(PairingError::Cancelled, &mut self.errors);
                }
                if let Some(dongle) = self.dongles.get_mut(&dongle) {
                    dongle.cancel_pairing(PairingError::Cancelled, &mut self.errors);
                }
            }
            Command::ClearBonds => {
                let (unit, dongle) = (self.unit_id(target)?, self.dongle_id(target)?);
                if let Some(unit) = self.units.get_mut(&unit) {
                    unit.clear_bonds();
                }
                if let Some(dongle) = self.dongles.get_mut(&dongle) {
                    dongle.clear_bonds(&mut self.errors);
                }
            }
            Command::Screens { screens } => {
                self.world = World::new(screens)?;
                for unit in self.units.values_mut() {
                    unit.follow_screens(&self.world);
                }
            }
            Command::Pose {
                position_m,
                orientation_xyzw,
                at_ms,
            } => {
                let pose = ScenePose {
                    position_m,
                    orientation_xyzw,
                };
                self.on_unit(target, |unit, io| unit.set_pose(pose, at_ms, io.now_ms))??;
            }
            Command::Aim { x, y } => self.on_unit(target, |unit, io| unit.aim(x, y, io))??,
            Command::Motion { accel, gyro } => {
                self.on_unit(target, |unit, _io| unit.set_motion(accel, gyro))??;
            }
            Command::Shot => self.on_unit(target, Unit::shot)?,
            Command::Battery { percent, charging } => {
                self.on_unit(target, |unit, io| unit.set_battery(percent, charging, io))??;
            }
            Command::Advance { millis } => {
                let Some(end) = self.time_ms.checked_add(millis) else {
                    return Err(SimError::InvalidInput("clock overflow"));
                };
                // Fixed substeps make scripted reporting and timeout order independent of command
                // batching.
                while self.time_ms < end {
                    self.tick(self.time_ms.saturating_add(STEP_MS).min(end));
                }
            }
        }
        Ok(())
    }

    /// Completes pairings that became possible, then settles which unit is
    /// connected to which dongle.
    pub(crate) fn reconcile(&mut self) {
        while let (Some(dongle), Some(unit)) = (
            self.dongles
                .values_mut()
                .find(|dongle| dongle.plugged && dongle.pairing_deadline.is_some()),
            self.units
                .values_mut()
                .find(|unit| unit.in_range && unit.pairing_deadline.is_some()),
        ) {
            let bond = |peer| BondEntry {
                bd_addr: peer,
                ltk: BOND_KEY,
                security_level: 2,
                is_bonded: true,
                irk: None,
            };
            unit.pairing_deadline = None;
            // Its places can fill up while the window is open.
            if unit.add_bond(bond(dongle.address())).is_err() {
                unit.pairing_result(Err(PairingError::BondsFull), &mut self.errors);
                continue;
            }
            dongle.pairing_deadline = None;
            // The unit dropped its last host for the pairing.
            unit.set_link(Some(dongle.uuid));
            let name = DeviceName::from_str_lossy(&unit.name);
            dongle.bond = Some(Bond {
                entry: bond(unit.address()),
                name: name.clone(),
            });
            unit.pairing_result(
                Ok(BondedDevice {
                    addr: dongle.address(),
                    name: DeviceName::from_str_lossy("Odyssey Simulated Dongle"),
                }),
                &mut self.errors,
            );
            let paired = DongleToHost::PairingResult(PairingResult {
                result: Ok(BondedDevice {
                    addr: unit.address(),
                    name,
                }),
            });
            dongle.emit(&paired, &mut self.errors);
        }
        for accessory in self.accessories.values_mut() {
            let open = accessory.session().is_none_or(|session| {
                self.dongles
                    .get(&session.0)
                    .is_some_and(|dongle| dongle.session() == session)
            });
            if !open {
                accessory.unlink();
            }
        }
        for unit in self.units.values_mut() {
            let bonded: Vec<_> = self
                .dongles
                .values()
                .filter(|dongle| dongle.is_bonded_with(unit))
                .collect();
            unit.bonded = !bonded.is_empty();
            let in_reach = unit.in_range && self.time_ms >= unit.ble_resume;
            let reachable: Vec<_> = bonded
                .iter()
                .filter(|dongle| in_reach && dongle.plugged)
                .map(|dongle| dongle.uuid)
                .collect();
            // It has one link at a time, and keeps it for as long as it lasts.
            let kept = unit.link.filter(|dongle| reachable.contains(dongle));
            unit.set_link(kept.or_else(|| reachable.first().copied()));
        }
        for dongle in self.dongles.values_mut() {
            let uuid = dongle.uuid;
            dongle.set_connected(
                self.units
                    .values()
                    .filter(|unit| unit.link == Some(uuid))
                    .map(Unit::address),
                &mut self.errors,
            );
        }
    }

    pub(crate) fn tick(&mut self, time: u64) {
        let dt_s = time.saturating_sub(self.time_ms) as f64 / 1000.0;
        self.time_ms = time;
        for unit in self.units.values_mut() {
            unit.advance(dt_s, time, &mut self.errors);
        }
        for accessory in self.accessories.values_mut() {
            accessory.advance(time);
        }
        for dongle in self.dongles.values_mut() {
            if dongle
                .pairing_deadline
                .is_some_and(|deadline| deadline <= time)
            {
                dongle.cancel_pairing(PairingError::Timeout, &mut self.errors);
            }
            if dongle.next_advertisement.is_some_and(|due| due <= time) {
                dongle.next_advertisement = Some(time.saturating_add(accessory::ADVERTISE_MS));
                for message in Dongle::advertisements(&self.accessories, time) {
                    dongle.emit(&message, &mut self.errors);
                }
            }
        }
        self.reconcile();
        for unit in self.units.values_mut() {
            let mut io = Io {
                now_ms: time,
                ble: unit
                    .link
                    .and_then(|dongle| self.dongles.get(&dongle))
                    .and_then(|dongle| dongle.mux.as_ref()),
                world: &self.world,
                errors: &mut self.errors,
            };
            unit.emit(&mut io);
        }
    }
}

#[cfg(test)]
mod tests;
