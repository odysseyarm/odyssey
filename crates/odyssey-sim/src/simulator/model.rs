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
use super::unit::{Io, Link, Unit};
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
        self.with_unit(uuid, |unit, io| unit.transfer(bytes, Link::Usb, io));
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
                }) if dongle.negotiated
                    && channel == Channel::Control
                    && dongle.connected.contains(&unit) =>
                {
                    self.with_unit(unit, |unit, io| unit.transfer(&bytes, Link::Ble, io));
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
            dongle.pairing_deadline = None;
            let bond = |peer| BondEntry {
                bd_addr: peer,
                ltk: BOND_KEY,
                security_level: 2,
                is_bonded: true,
                irk: None,
            };
            unit.pairing_deadline = None;
            unit.bond = Some(bond(dongle.uuid));
            let name = DeviceName::from_str_lossy(&unit.name);
            dongle.bond = Some(Bond {
                entry: bond(unit.uuid),
                name: name.clone(),
            });
            unit.pairing_result(
                Ok(BondedDevice {
                    addr: dongle.uuid,
                    name: DeviceName::from_str_lossy("Odyssey Simulated Dongle"),
                }),
                &mut self.errors,
            );
            let paired = DongleToHost::PairingResult(PairingResult {
                result: Ok(BondedDevice {
                    addr: unit.uuid,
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
            let dongle = unit
                .bond
                .as_ref()
                .filter(|ours| ours.is_bonded)
                .and_then(|ours| {
                    self.dongles.get(&ours.bd_addr).filter(|dongle| {
                        dongle.bond.as_ref().is_some_and(|bond| {
                            let theirs = &bond.entry;
                            theirs.bd_addr == unit.uuid
                                && theirs.is_bonded
                                && theirs.ltk == ours.ltk
                        })
                    })
                });
            unit.bonded = dongle.is_some();
            let link = dongle
                .filter(|dongle| unit.in_range && dongle.plugged && self.time_ms >= unit.ble_resume)
                .map(|dongle| dongle.uuid);
            unit.set_link(link);
        }
        for dongle in self.dongles.values_mut() {
            let uuid = dongle.uuid;
            dongle.set_connected(
                self.units
                    .values()
                    .filter(|unit| unit.link == Some(uuid))
                    .map(|unit| &unit.uuid),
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
mod tests {
    use odyssey_protocol::accessory::{
        self, BOND_CAPACITY, Command as AccessoryCommand, Error as AccessoryError,
        Event as AccessoryEvent, Profile, Reply, Request as AccessoryRequest,
    };
    use odyssey_protocol::image::{ImageCommand, ImageStatusCode, ImageStreamConfig};
    use odyssey_protocol::marker_control::Mode;
    use odyssey_protocol::v1::{
        BLE_SDU, BondRecord, Capabilities, DONGLE_RX, DeviceKind, DongleRequest, DongleResponse,
        HostHello, MarkerOtaExchange, PairingStart, Request, Response, Stream, StreamAction,
        StreamUpdate, UnitMsg, UpdateBondName,
    };
    use odyssey_protocol::{List, Port, ota};

    use super::super::transfer::{ToHost, encode, encode_request, read_all};
    use super::super::{dongle_uuid, unit_uuid};
    use super::*;

    fn model() -> Model {
        Model::new(broadcast::channel(1).0, SensorModel::default())
    }

    fn run(model: &mut Model, target: Target, command: Command) {
        model.command(target, command).unwrap();
    }

    fn connected(model: &Model, dongle: Uuid) -> &[Uuid] {
        &model.dongles[&dongle].connected
    }

    fn dongle_request(id: u16, body: DongleRequest) -> Vec<u8> {
        encode(&HostToDongle::Request { id, body }, DONGLE_RX).unwrap()
    }

    /// A plugged dongle whose host endpoint is the returned receiver.
    fn plugged_dongle(model: &mut Model) -> mpsc::Receiver<ToHost> {
        run(
            model,
            Target::default(),
            Command::DongleUsb { plugged: true },
        );
        let (sender, transfers) = mpsc::channel(32);
        model.dongles.get_mut(&DONGLE_UUID).unwrap().mux = Some(sender);
        transfers
    }

    fn from_dongle(transfers: &mut mpsc::Receiver<ToHost>) -> Vec<DongleToHost> {
        let mut messages = Vec::new();
        while let Ok(transfer) = transfers.try_recv() {
            messages.extend(read_all::<DongleToHost>(&transfer));
        }
        messages
    }

    #[tokio::test]
    async fn nested_relay_routes_control_and_sensor_data_by_identity() {
        use odyssey_usb::device::{MuxDevice, VmConnectionInfo};
        use tokio_stream::StreamExt as _;

        let mut model = model();
        let mut replies = plugged_dongle(&mut model);
        let target = Target::default();
        run(&mut model, target, Command::BleRange { in_range: true });
        run(&mut model, target, Command::Pair { timeout_ms: 500 });
        assert_eq!(connected(&model, DONGLE_UUID), &[UNIT_UUID]);
        let _ = from_dongle(&mut replies);

        let root = dongle_uuid(1);
        let mut bridge = Dongle::new(root);
        bridge.set_plugged(true);
        bridge.set_connected([DONGLE_UUID].iter(), &mut model.errors);
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        let (sender, incoming) = mpsc::channel(32);
        bridge.mux = Some(sender);
        let forward = async {
            while let Some(transfer) = rx.recv().await {
                for item in Reader::<HostToDongle>::new(Channel::Control, &transfer) {
                    match item {
                        Item::Message(HostToDongle::Request { id, body }) => {
                            bridge.request(
                                id,
                                body,
                                &mut model.accessories,
                                model.time_ms,
                                &mut model.errors,
                            );
                        }
                        Item::Message(HostToDongle::Relay {
                            unit,
                            channel: Channel::Control,
                            bytes,
                        }) if bridge.negotiated && bridge.connected.contains(&unit) => {
                            model.mux_transfer(unit, &bytes);
                            model.tick(model.time_ms + 20);
                            while let Ok((channel, transfer)) = replies.try_recv() {
                                let mut bytes = List::default();
                                bytes.0.extend_from_slice(&transfer).unwrap();
                                bridge.emit(
                                    &DongleToHost::Relay {
                                        unit,
                                        channel,
                                        bytes,
                                    },
                                    &mut model.errors,
                                );
                            }
                        }
                        other => panic!("invalid transfer to bridge: {other:?}"),
                    }
                }
            }
        };
        let client = async {
            let mux = MuxDevice::connect_simulated(
                odyssey_protocol::USB_INTERFACE_PROTOCOL,
                tx,
                incoming,
            )
            .await
            .unwrap()
            .into_device()
            .unwrap();
            let inner = mux
                .open_relay(DONGLE_UUID)
                .await
                .unwrap()
                .into_device()
                .unwrap();
            assert!(matches!(
                inner.open_relay(root).await,
                Err(odyssey_usb::Error::InvalidArgument(_))
            ));
            assert_eq!(
                inner.request_devices().await.unwrap().as_slice(),
                &[UNIT_UUID]
            );
            let keys = inner.supported_endpoints().await.unwrap().unwrap();
            assert!(keys.contains(&DongleRequest::ListDevices.key()));
            let route = VmConnectionInfo::ViaMux {
                mux: inner,
                device_addr: UNIT_UUID,
            };
            assert!(matches!(
                route.clone().open(Some(unit_uuid(2))).await,
                Err(odyssey_usb::Error::InvalidArgument(_))
            ));
            let tracker = route
                .open(Some(UNIT_UUID))
                .await
                .unwrap()
                .into_device()
                .unwrap();
            let keys = tracker.supported_endpoints().await.unwrap().unwrap();
            assert!(keys.contains(&Request::Reboot.key()));
            assert!(!keys.contains(&Request::PowerOff.key()));
            let mut imu = tracker.stream_imu().await.unwrap();
            assert_eq!(tracker.read_uuid().await.unwrap(), UNIT_UUID);
            assert!(imu.next().await.unwrap().timestamp > 0);
        };
        tokio::select! {
            () = client => {}
            () = forward => panic!("bridge closed before the client finished"),
            () = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("relay timeout"),
        }
    }

    #[test]
    fn the_dongle_answers_hello_as_a_dongle() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        let hello = dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE));
        model.mux_transfer(DONGLE_UUID, &hello);
        let messages = from_dongle(&mut transfers);
        let [
            DongleToHost::Response {
                id: 1,
                key,
                result: Ok(DongleResponse::Hello(hello)),
            },
        ] = messages.as_slice()
        else {
            panic!("Hello is answered: {messages:?}");
        };
        assert_eq!(*key, odyssey_protocol::v1::rpc::DONGLE_HELLO_KEY);
        assert_eq!(hello.kind, DeviceKind::Dongle);
        assert_eq!(hello.serial, DONGLE_UUID);
        assert_eq!(hello.protocol, HostHello::TO_DONGLE.protocol);
        assert_eq!(usize::from(hello.max_message), DONGLE_RX);
        assert!(hello.firmware_version.known().is_some());
    }

    #[test]
    fn dongle_advertises_its_family_but_refuses_control_until_compatible() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        let [major, minor, _] = HostHello::TO_DONGLE.protocol;
        for protocol in [[major, minor - 1, 9], [major, minor + 1, 0]] {
            let request = DongleRequest::Hello(HostHello { protocol });
            model.mux_transfer(DONGLE_UUID, &dongle_request(1, request));
            assert!(matches!(
                from_dongle(&mut transfers).as_slice(),
                [DongleToHost::Response {
                    key: odyssey_protocol::v1::rpc::DONGLE_HELLO_KEY,
                    result: Ok(DongleResponse::Hello(hello)),
                    ..
                }] if hello.protocol == HostHello::TO_DONGLE.protocol
            ));
            assert!(!model.dongles[&DONGLE_UUID].negotiated);

            model.mux_transfer(DONGLE_UUID, &dongle_request(2, DongleRequest::ListDevices));
            assert!(matches!(
                from_dongle(&mut transfers).as_slice(),
                [DongleToHost::Response {
                    result: Err(Error::Unsupported),
                    ..
                }]
            ));
        }

        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(3, DongleRequest::Hello(HostHello::TO_DONGLE)),
        );
        assert!(matches!(
            from_dongle(&mut transfers).as_slice(),
            [DongleToHost::Response {
                key,
                result: Ok(DongleResponse::Hello(_)),
                ..
            }] if *key == odyssey_protocol::v1::rpc::DONGLE_HELLO_KEY
        ));
        model.mux_transfer(DONGLE_UUID, &dongle_request(4, DongleRequest::ListDevices));
        assert!(matches!(
            from_dongle(&mut transfers).as_slice(),
            [DongleToHost::Response {
                result: Ok(DongleResponse::Devices(_)),
                ..
            }]
        ));
    }

    #[test]
    fn dongle_usb_reconnect_requires_fresh_agreement() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE)),
        );
        from_dongle(&mut transfers);
        model.mux_transfer(DONGLE_UUID, &dongle_request(2, DongleRequest::ListDevices));
        assert!(matches!(
            from_dongle(&mut transfers).as_slice(),
            [DongleToHost::Response {
                result: Ok(DongleResponse::Devices(_)),
                ..
            }]
        ));

        run(
            &mut model,
            Target::default(),
            Command::DongleUsb { plugged: false },
        );
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(DONGLE_UUID, &dongle_request(3, DongleRequest::ListDevices));
        assert!(matches!(
            from_dongle(&mut transfers).as_slice(),
            [DongleToHost::Response {
                result: Err(Error::Unsupported),
                ..
            }]
        ));
    }

    #[test]
    fn a_dongle_whose_descriptor_reads_protocol_zero_ignores_every_transfer() {
        let mut model = model();
        let _transfers = plugged_dongle(&mut model);
        run(
            &mut model,
            Target::default(),
            Command::DongleInterfaceProtocol { protocol: 0 },
        );
        // Re-enumeration dropped the endpoint, so a host that claims it anyway hears nothing.
        let (sender, mut silent) = mpsc::channel(8);
        model.dongles.get_mut(&DONGLE_UUID).unwrap().mux = Some(sender);
        let hello = dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE));
        model.mux_transfer(DONGLE_UUID, &hello);
        silent.try_recv().unwrap_err();
    }

    #[test]
    fn a_dongle_reports_its_device_list_only_when_it_changes() {
        let mut host = Host::new();
        let subscribed = host.request(DongleRequest::SubscribeDevices);
        assert!(
            matches!(
                subscribed.as_slice(),
                [DongleToHost::Response {
                    result: Ok(DongleResponse::Ok),
                    ..
                }]
            ),
            "{subscribed:?}"
        );

        run(
            &mut host.model,
            Target::default(),
            Command::Pair { timeout_ms: 1000 },
        );
        let lists = |host: &mut Host| -> Vec<Vec<Uuid>> {
            from_dongle(&mut host.transfers)
                .into_iter()
                .filter_map(|message| match message {
                    DongleToHost::DevicesChanged(devices) => Some(devices.0.to_vec()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(lists(&mut host), [vec![UNIT_UUID]]);
        let away = Command::BleRange { in_range: false };
        run(&mut host.model, Target::default(), away.clone());
        assert_eq!(lists(&mut host), [Vec::<Uuid>::new()]);
        run(&mut host.model, Target::default(), away);
        assert!(lists(&mut host).is_empty(), "nothing changed");
    }

    #[test]
    fn an_undecodable_dongle_request_is_answered_unsupported() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        let mut request = dongle_request(1, DongleRequest::CancelPairing);
        // Byte 3 starts the command key, after the length, the message tag and the header byte.
        request[3] ^= 0xff;
        model.mux_transfer(DONGLE_UUID, &request);
        let messages = from_dongle(&mut transfers);
        assert!(
            matches!(
                messages.as_slice(),
                [DongleToHost::Response {
                    id: 1,
                    key,
                    result: Err(Error::Unsupported)
                }] if *key == odyssey_protocol::v1::rpc::ERROR_KEY
            ),
            "{messages:?}"
        );
    }

    /// The host's side of a dongle that has answered `Hello`.
    struct Host {
        model: Model,
        transfers: mpsc::Receiver<ToHost>,
    }

    const BOARD: Uuid = accessory_uuid(0);
    const MAG: Uuid = accessory_uuid(1);
    const MANTIS: Uuid = accessory_uuid(2);

    impl Host {
        fn new() -> Self {
            let mut model = model();
            let transfers = plugged_dongle(&mut model);
            let mut host = Self { model, transfers };
            host.request(DongleRequest::Hello(HostHello::TO_DONGLE));
            host
        }

        fn request(&mut self, body: DongleRequest) -> Vec<DongleToHost> {
            self.model
                .mux_transfer(DONGLE_UUID, &dongle_request(1, body));
            from_dongle(&mut self.transfers)
        }

        fn run(&mut self, command: Command) -> Vec<AccessoryEvent> {
            run(&mut self.model, Target::default(), command);
            self.events()
        }

        fn events(&mut self) -> Vec<AccessoryEvent> {
            accessory_events(from_dongle(&mut self.transfers))
        }

        /// The completion of `command` and the events that came with it.
        fn accessory(
            &mut self,
            command: AccessoryCommand,
        ) -> (Result<Reply, AccessoryError>, Vec<AccessoryEvent>) {
            // The completion carries the accessory request's own id, not the wire request id.
            let request = AccessoryRequest { id: 700, command };
            let mut messages = self.request(DongleRequest::Accessory(request));
            assert!(
                matches!(
                    messages.remove(0),
                    DongleToHost::Response {
                        id: 1,
                        result: Ok(DongleResponse::Ok),
                        ..
                    }
                ),
                "{command:?}"
            );
            let at = messages
                .iter()
                .position(|message| matches!(message, DongleToHost::AccessoryCompletion(_)))
                .expect("every accessory request completes");
            let DongleToHost::AccessoryCompletion(completion) = messages.remove(at) else {
                unreachable!()
            };
            assert_eq!(completion.id, 700);
            (completion.result, accessory_events(messages))
        }

        fn connect(
            &mut self,
            address: Uuid,
            profile: Profile,
            enroll: bool,
        ) -> Result<Reply, AccessoryError> {
            self.accessory(AccessoryCommand::Connect {
                address,
                profile,
                enroll,
            })
            .0
        }
    }

    fn accessory_events(messages: Vec<DongleToHost>) -> Vec<AccessoryEvent> {
        messages
            .into_iter()
            .map(|message| match message {
                DongleToHost::AccessoryEvent(event) => event,
                other => panic!("not an accessory event: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_scanning_dongle_reports_every_accessory_in_range_until_it_connects() {
        let discovered = |events: Vec<AccessoryEvent>| -> Vec<Uuid> {
            events
                .into_iter()
                .filter_map(|event| match event {
                    AccessoryEvent::Discovered { address, .. } => Some(address),
                    _ => None,
                })
                .collect()
        };
        let mut host = Host::new();
        assert_eq!(host.run(Command::Advance { millis: 2000 }), Vec::new());
        let (result, events) = host.accessory(AccessoryCommand::Scan { enabled: true });
        assert_eq!(result, Ok(Reply::Done()));
        assert_eq!(discovered(events), [BOARD, MAG, MANTIS]);

        host.connect(MAG, Profile::DryFireMag, false).unwrap();
        host.run(Command::AccessoryRange {
            uuid: MANTIS,
            in_range: false,
        });
        let events = host.run(Command::Advance { millis: 1000 });
        assert_eq!(discovered(events), [BOARD]);

        host.accessory(AccessoryCommand::Scan { enabled: false })
            .0
            .unwrap();
        assert_eq!(host.run(Command::Advance { millis: 2000 }), Vec::new());
    }

    #[test]
    fn a_marker_board_bonds_only_while_its_pairing_window_is_open() {
        let board = |enroll| (BOARD, Profile::MarkerControlBoard, enroll);
        let mut host = Host::new();
        let connect =
            |host: &mut Host, (address, profile, enroll)| host.connect(address, profile, enroll);
        for enroll in [false, true] {
            assert_eq!(
                connect(&mut host, board(enroll)),
                Err(AccessoryError::Security)
            );
        }
        host.run(Command::MarkerPairing { uuid: BOARD });
        host.run(Command::Advance { millis: 180_000 });
        assert_eq!(
            connect(&mut host, board(true)),
            Err(AccessoryError::Security)
        );

        host.run(Command::MarkerPairing { uuid: BOARD });
        assert_eq!(connect(&mut host, board(true)), Ok(Reply::Done()));
        assert_eq!(connect(&mut host, board(false)), Err(AccessoryError::Busy));
        let (result, events) = host.accessory(AccessoryCommand::Disconnect { address: BOARD });
        assert_eq!(result, Ok(Reply::Done()));
        assert!(matches!(
            events.as_slice(),
            [
                AccessoryEvent::Error {
                    error: AccessoryError::Disconnected,
                    ..
                },
                AccessoryEvent::Disconnected { .. }
            ]
        ));
        // The bond outlives the connection.
        assert_eq!(connect(&mut host, board(false)), Ok(Reply::Done()));
    }

    #[test]
    fn a_marker_board_lights_while_demanded_and_follows_its_mode() {
        let mut host = Host::new();
        let lit = |host: &Host| {
            let mut snapshot = Snapshot::default();
            host.model.publish(&mut snapshot);
            snapshot.accessory(BOARD).unwrap().lit
        };
        let demand = AccessoryCommand::MarkerDemand {
            address: BOARD,
            active: true,
        };
        assert_eq!(host.accessory(demand).0, Err(AccessoryError::NotConnected));
        host.run(Command::MarkerPairing { uuid: BOARD });
        host.connect(BOARD, Profile::MarkerControlBoard, true)
            .unwrap();

        host.accessory(demand).0.unwrap();
        let auto = AccessoryCommand::MarkerMode {
            address: BOARD,
            mode: Mode::Auto,
        };
        host.accessory(auto).0.unwrap();
        host.run(Command::Advance { millis: 5990 });
        assert!(lit(&host), "setting the same mode again changes nothing");
        host.run(Command::Advance { millis: 10 });
        assert!(!lit(&host), "an unrenewed demand expires");

        host.accessory(demand).0.unwrap();
        host.run(Command::MarkerPairing { uuid: BOARD });
        assert!(!lit(&host), "opening the pairing window drops the demand");

        for (mode, expected) in [(Mode::On, true), (Mode::Off, false)] {
            let set = AccessoryCommand::MarkerMode {
                address: BOARD,
                mode,
            };
            host.accessory(set).0.unwrap();
            host.accessory(demand).0.unwrap();
            assert_eq!(lit(&host), expected, "{mode:?}");
        }
    }

    #[test]
    fn a_marker_board_reports_its_firmware_but_takes_no_image() {
        let mut host = Host::new();
        let exchange = |request: ota::Request<'_>| {
            let mut frame = [0; ota::MAX_FRAME];
            let len = request.encode(&mut frame).unwrap();
            let mut bytes = List::default();
            bytes.0.extend_from_slice(&frame[..len]).unwrap();
            DongleRequest::MarkerOta(MarkerOtaExchange {
                address: BOARD,
                frame: bytes,
            })
        };
        let answer = |messages: Vec<DongleToHost>| match messages.as_slice() {
            [DongleToHost::Response { result, .. }] => result.clone(),
            other => panic!("one answer: {other:?}"),
        };
        assert!(matches!(
            answer(host.request(exchange(ota::Request::Query))),
            Err(Error::InvalidArgument)
        ));
        host.run(Command::MarkerPairing { uuid: BOARD });
        host.connect(BOARD, Profile::MarkerControlBoard, true)
            .unwrap();
        let begin = ota::Request::Begin {
            image: ota::Image::Application,
            size: 4,
            crc32: 0,
        };
        for (request, expected) in [
            (ota::Request::Query, ota::Code::Ok),
            (begin, ota::Code::Unsupported),
        ] {
            let Ok(DongleResponse::MarkerOta(reply)) = answer(host.request(exchange(request)))
            else {
                panic!("a connected board answers {request:?}");
            };
            assert!(reply.firmware_version.known().is_some());
            let status = ota::Status::decode(&reply.status.unwrap()).unwrap();
            assert_eq!((status.error, status.supported), (expected, 0));
        }
    }

    #[test]
    fn a_dongle_stays_paired_with_a_limited_number_of_boards() {
        let mut host = Host::new();
        let boards: Vec<_> = (10..).map(accessory_uuid).take(BOND_CAPACITY + 1).collect();
        let pair = |host: &mut Host, uuid| {
            host.run(Command::MarkerPairing { uuid });
            host.connect(uuid, Profile::MarkerControlBoard, true)?;
            host.accessory(AccessoryCommand::Disconnect { address: uuid })
                .0
        };
        for &uuid in &boards {
            let kind = AccessoryKind::MarkerBoard;
            host.run(Command::AddAccessory { uuid, kind });
        }
        let (&new, paired) = boards.split_last().unwrap();
        for &board in paired {
            pair(&mut host, board).unwrap();
        }
        assert_eq!(pair(&mut host, new), Err(AccessoryError::BondStorage));

        let removed = paired[0];
        let remove = DongleRequest::RemoveAccessoryBond(removed);
        for expected in [true, false] {
            let answer = host.request(remove.clone());
            assert!(
                matches!(answer.as_slice(), [DongleToHost::Response { result, .. }]
                    if result.is_ok() == expected),
                "{answer:?}"
            );
        }
        pair(&mut host, new).unwrap();
        assert_eq!(
            host.connect(removed, Profile::MarkerControlBoard, false),
            Err(AccessoryError::Security)
        );
        let answer = host.request(DongleRequest::ListAccessoryBonds);
        assert!(
            matches!(answer.as_slice(), [DongleToHost::Response {
                result: Ok(DongleResponse::AccessoryBonds(listed)),
                ..
            }] if listed.0[..] == boards[1..]),
            "{answer:?}"
        );
    }

    #[test]
    fn a_connected_accessory_reports_shots_and_its_loss() {
        let mut host = Host::new();
        let shot = Command::AccessoryShot { uuid: MANTIS };
        host.model
            .command(Target::default(), shot.clone())
            .unwrap_err();
        assert_eq!(
            host.connect(MANTIS, Profile::DryFireMag, false),
            Err(AccessoryError::InvalidProfile)
        );
        host.connect(MANTIS, Profile::MantisX, false).unwrap();
        let events = host.run(shot.clone());
        assert!(
            matches!(events.as_slice(), [AccessoryEvent::Notification { address: MANTIS, data, .. }]
                if data.0.as_slice() == [accessory::MANTIS_SHOT_MARKER]),
            "{events:?}"
        );
        let events = host.run(Command::AccessoryRange {
            uuid: MANTIS,
            in_range: false,
        });
        assert!(matches!(
            events.last(),
            Some(AccessoryEvent::Disconnected { address: MANTIS })
        ));
        assert_eq!(
            host.connect(MANTIS, Profile::MantisX, false),
            Err(AccessoryError::UnknownPeer)
        );
    }

    #[test]
    fn accessories_have_their_own_connection_slots() {
        let mut host = Host::new();
        for index in 1..=4 {
            if index > 2 {
                host.run(Command::AddAccessory {
                    uuid: accessory_uuid(index),
                    kind: AccessoryKind::DryFireMag,
                });
            }
            let profile = if index == 2 {
                Profile::MantisX
            } else {
                Profile::DryFireMag
            };
            let expected = if index <= 3 {
                Ok(Reply::Done())
            } else {
                Err(AccessoryError::Capacity)
            };
            assert_eq!(
                host.connect(accessory_uuid(index), profile, false),
                expected
            );
        }
        let Ok(Reply::Capabilities(capabilities)) =
            host.accessory(AccessoryCommand::Capabilities()).0
        else {
            panic!("the dongle reports its capacity");
        };
        assert_eq!(capabilities.connected_accessories, 3);
        assert_eq!(capabilities.connected_trackers, 0);

        // Replugging closes every accessory link.
        for plugged in [false, true] {
            host.run(Command::DongleUsb { plugged });
        }
        let mut snapshot = Snapshot::default();
        host.model.publish(&mut snapshot);
        assert!(
            snapshot
                .accessories
                .iter()
                .all(|accessory| accessory.dongle.is_none())
        );
    }

    /// What a host reads from the dongle's endpoint: each relayed unit message with its channel.
    fn relayed(transfers: &mut mpsc::Receiver<ToHost>) -> Vec<(Channel, UnitMsg)> {
        let mut messages = Vec::new();
        for message in from_dongle(transfers) {
            let DongleToHost::Relay {
                unit,
                channel,
                bytes,
            } = message
            else {
                panic!("not a relay: {message:?}");
            };
            assert_eq!(unit, UNIT_UUID);
            messages.extend(
                read_all::<UnitMsg>(&(channel, bytes.0.to_vec()))
                    .into_iter()
                    .map(|message| (channel, message)),
            );
        }
        messages
    }

    fn relay_to_unit(request_id: u16, body: Request) -> Vec<u8> {
        let mut bytes = List::default();
        bytes
            .0
            .extend_from_slice(&encode_request(request_id, body))
            .unwrap();
        let relay = HostToDongle::Relay {
            unit: UNIT_UUID,
            channel: Channel::Control,
            bytes,
        };
        encode(&relay, DONGLE_RX).unwrap()
    }

    #[test]
    fn a_unit_reached_through_the_dongle_answers_over_the_relay() {
        let mut model = model();
        run(
            &mut model,
            Target::default(),
            Command::DongleUsb { plugged: true },
        );
        run(
            &mut model,
            Target::default(),
            Command::Pair { timeout_ms: 1000 },
        );
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID]);
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE)),
        );
        from_dongle(&mut transfers);

        let hello = relay_to_unit(1, Request::Hello(HostHello::TO_TRACKER));
        model.mux_transfer(DONGLE_UUID, &hello);
        let messages = relayed(&mut transfers);
        let [
            (
                Channel::Control,
                UnitMsg::Response {
                    id: 1,
                    key: odyssey_protocol::v1::rpc::HELLO_KEY,
                    result: Ok(Response::Hello(hello)),
                },
            ),
        ] = messages.as_slice()
        else {
            panic!("Hello is answered on the control channel: {messages:?}");
        };
        assert_eq!(hello.serial, UNIT_UUID);
        assert_eq!(usize::from(hello.max_message), BLE_SDU);
        assert!(!hello.capabilities.contains(Capabilities::OTA));
        for version in [
            hello.firmware_version,
            hello.netcore_version,
            hello.bootloader_version,
        ] {
            assert!(version.known().is_some());
        }

        let capture = ImageCommand::Start {
            generation: 1,
            config: ImageStreamConfig {
                camera: Port::Nf,
                fps: 5,
            },
        };
        let start = relay_to_unit(2, Request::ImageCommand(capture));
        model.mux_transfer(DONGLE_UUID, &start);
        let messages = relayed(&mut transfers);
        let [
            (
                Channel::Control,
                UnitMsg::Response {
                    id: 2,
                    result: Ok(Response::Ok),
                    ..
                },
            ),
            (Channel::Control, UnitMsg::ImageStatus(status)),
        ] = messages.as_slice()
        else {
            panic!("capture is refused over BLE: {messages:?}");
        };
        assert_eq!(status.status, ImageStatusCode::UsbRequired);

        let enable = Request::StreamUpdate(StreamUpdate {
            stream: Stream::Imu,
            action: StreamAction::Enable,
        });
        model.mux_transfer(DONGLE_UUID, &relay_to_unit(3, enable));
        relayed(&mut transfers);
        model.tick(1000);
        let messages = relayed(&mut transfers);
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, (Channel::Data, UnitMsg::ImuBatch(_)))),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .all(|(channel, message)| (*channel == Channel::Data) == message.is_report()),
            "{messages:?}"
        );
    }

    #[test]
    fn a_unit_keeps_the_streams_of_its_hosts_apart() {
        let mut model = model();
        let mut dongle = plugged_dongle(&mut model);
        run(
            &mut model,
            Target::default(),
            Command::Pair { timeout_ms: 1000 },
        );
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE)),
        );
        let switch = |action| {
            Request::StreamUpdate(StreamUpdate {
                stream: Stream::Imu,
                action,
            })
        };
        let hello = relay_to_unit(1, Request::Hello(HostHello::TO_TRACKER));
        model.mux_transfer(DONGLE_UUID, &hello);
        let enable = relay_to_unit(2, switch(StreamAction::Enable));
        model.mux_transfer(DONGLE_UUID, &enable);
        from_dongle(&mut dongle);
        // The number of motion reports over the dongle in the next 100 ms.
        let over_ble = |model: &mut Model, dongle: &mut mpsc::Receiver<ToHost>| {
            relayed(dongle);
            model.tick(model.time_ms + 100);
            relayed(dongle)
                .iter()
                .filter(|(_, message)| matches!(message, UnitMsg::ImuBatch(_)))
                .count()
        };
        assert!(over_ble(&mut model, &mut dongle) > 0);

        run(
            &mut model,
            Target::default(),
            Command::UnitUsb { plugged: true },
        );
        let (sender, mut usb) = mpsc::channel(64);
        model.units.get_mut(&UNIT_UUID).unwrap().usb = Some(sender);
        let over_usb = |model: &mut Model, usb: &mut mpsc::Receiver<ToHost>| {
            while usb.try_recv().is_ok() {}
            model.tick(model.time_ms + 100);
            std::iter::from_fn(|| usb.try_recv().ok())
                .flat_map(|transfer| read_all::<UnitMsg>(&transfer))
                .filter(|message| matches!(message, UnitMsg::ImuBatch(_)))
                .count()
        };
        let ask = |model: &mut Model, request| {
            model.unit_transfer(UNIT_UUID, &encode_request(1, request));
        };
        ask(&mut model, Request::Hello(HostHello::TO_TRACKER));
        assert_eq!(over_usb(&mut model, &mut usb), 0, "USB asked for nothing");
        assert!(over_ble(&mut model, &mut dongle) > 0);
        ask(&mut model, switch(StreamAction::Enable));
        assert!(over_usb(&mut model, &mut usb) > 0);
        assert_eq!(over_ble(&mut model, &mut dongle), 0);
        // It may stop them for a moment only, so they don't go back to the other host yet.
        ask(&mut model, switch(StreamAction::DisableAll));
        assert_eq!(over_usb(&mut model, &mut usb), 0);
        assert_eq!(over_ble(&mut model, &mut dongle), 0);

        // The host on USB stopped only its own.
        run(
            &mut model,
            Target::default(),
            Command::UnitUsb { plugged: false },
        );
        assert!(over_ble(&mut model, &mut dongle) > 0);
    }

    #[test]
    fn a_transfer_for_a_unit_that_is_not_connected_is_dropped() {
        let (errors, mut reported) = broadcast::channel(16);
        let mut model = Model::new(errors, SensorModel::default());
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(HostHello::TO_DONGLE)),
        );
        from_dongle(&mut transfers);
        let hello = relay_to_unit(1, Request::Hello(HostHello::TO_TRACKER));
        model.mux_transfer(DONGLE_UUID, &hello);
        assert!(from_dongle(&mut transfers).is_empty());
        assert!(matches!(reported.try_recv(), Ok(SimError::Unsupported(_))));
    }

    #[test]
    fn a_dongle_keeps_the_name_of_a_unit_until_it_gets_another_one() {
        let mut host = Host::new();
        let bond = |unit| {
            DongleRequest::AddBond(BondRecord {
                addr: unit,
                ltk: [0; 16],
                security_level: 2,
                bonded: true,
                irk: None,
            })
        };
        let name = |host: &mut Host| match host.request(DongleRequest::ListBonds).remove(0) {
            DongleToHost::Response {
                result: Ok(DongleResponse::Bonds(bonds)),
                ..
            } => bonds.first().map(|bond| bond.name.to_string()),
            other => panic!("ListBonds is answered: {other:?}"),
        };
        host.request(bond(unit_uuid(0)));
        host.request(DongleRequest::UpdateBondName(UpdateBondName {
            unit: unit_uuid(0),
            name: DeviceName::from_str_lossy("Left"),
        }));
        host.request(bond(unit_uuid(0)));
        assert_eq!(name(&mut host).as_deref(), Some("Left"));
        host.request(bond(unit_uuid(1)));
        assert_eq!(name(&mut host).as_deref(), Some(""));
        host.request(DongleRequest::ClearBonds);
        assert_eq!(name(&mut host), None);
    }

    #[test]
    fn clearing_the_bonds_of_a_dongle_cancels_its_pairing() {
        let mut host = Host::new();
        host.request(DongleRequest::StartPairing(PairingStart {
            timeout_ms: 1000,
        }));
        let messages = host.request(DongleRequest::ClearBonds);
        assert!(
            matches!(
                messages.as_slice(),
                [
                    DongleToHost::PairingResult(PairingResult {
                        result: Err(PairingError::Cancelled)
                    }),
                    DongleToHost::Response {
                        result: Ok(DongleResponse::Ok),
                        ..
                    }
                ]
            ),
            "{messages:?}"
        );
    }

    #[test]
    fn a_dongle_connects_only_the_unit_it_last_paired_with() {
        let mut model = model();
        let (second_unit, second_dongle) = (unit_uuid(1), dongle_uuid(1));
        run(
            &mut model,
            Target::default(),
            Command::AddUnit { uuid: second_unit },
        );
        run(
            &mut model,
            Target::default(),
            Command::AddDongle {
                uuid: second_dongle,
            },
        );
        for dongle in [DONGLE_UUID, second_dongle] {
            run(
                &mut model,
                Target::dongle(dongle),
                Command::DongleUsb { plugged: true },
            );
        }
        let pair = Command::Pair { timeout_ms: 1000 };
        run(&mut model, Target::default(), pair.clone());
        run(&mut model, Target::unit(second_unit), pair.clone());
        assert_eq!(connected(&model, DONGLE_UUID), [second_unit]);
        assert!(!model.units[&UNIT_UUID].bonded);
        run(&mut model, Target::default(), pair.clone());
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID]);

        let moved = Target {
            unit: Some(second_unit),
            dongle: Some(second_dongle),
        };
        run(&mut model, moved, pair);
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID]);
        assert_eq!(connected(&model, second_dongle), [second_unit]);

        run(&mut model, moved, Command::BleRange { in_range: false });
        assert_eq!(connected(&model, second_dongle), &[] as &[Uuid]);
        assert!(model.units[&second_unit].bonded);

        run(
            &mut model,
            Target::default(),
            Command::RemoveDongle { uuid: DONGLE_UUID },
        );
        assert_eq!(model.units[&UNIT_UUID].link, None);
        assert!(!model.units[&UNIT_UUID].bonded);
    }

    #[test]
    fn a_restarted_unit_reconnects_and_forgets_its_sessions() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        run(
            &mut model,
            Target::default(),
            Command::Pair { timeout_ms: 1000 },
        );
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID]);
        let ask = |model: &mut Model, id, request| {
            model.unit_transfer(UNIT_UUID, &encode_request(id, request));
        };
        let (sender, mut usb) = mpsc::channel(32);
        let unit = model.units.get_mut(&UNIT_UUID).unwrap();
        unit.plugged = true;
        unit.usb = Some(sender);
        unit.ble_host.negotiated = true;
        ask(&mut model, 1, Request::Hello(HostHello::TO_TRACKER));
        ask(&mut model, 2, Request::Reboot);
        let _ = (from_dongle(&mut transfers), usb.try_recv());

        model.tick(model.time_ms + 50);
        let unit = &model.units[&UNIT_UUID];
        assert!(unit.link.is_none() && !unit.ble_host.negotiated && !unit.usb_host.negotiated);
        assert_eq!(connected(&model, DONGLE_UUID), &[] as &[Uuid]);

        model.tick(model.time_ms + 50);
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID]);
        assert!(!model.units[&UNIT_UUID].ble_host.negotiated);
    }

    #[test]
    fn only_simulated_unused_addresses_can_be_added() {
        let mut model = model();
        let add =
            |model: &mut Model, uuid| model.command(Target::default(), Command::AddUnit { uuid });
        assert!(add(&mut model, [1, 2, 3, 4, 5, 6]).is_err());
        assert!(add(&mut model, UNIT_UUID).is_err());
        assert!(add(&mut model, DONGLE_UUID).is_err());
        add(&mut model, unit_uuid(7)).unwrap();
        assert!(
            model
                .command(Target::unit(unit_uuid(9)), Command::Shot)
                .is_err()
        );
    }

    #[test]
    fn units_follow_timed_poses_and_their_gyro_adds_up_to_the_turn() {
        let mut model = model();
        let (sender, mut transfers) = mpsc::channel(256);
        run(
            &mut model,
            Target::default(),
            Command::UnitUsb { plugged: true },
        );
        model.units.get_mut(&UNIT_UUID).unwrap().usb = Some(sender);
        model.unit_transfer(
            UNIT_UUID,
            &encode_request(1, Request::Hello(HostHello::TO_TRACKER)),
        );
        let enable = Request::StreamUpdate(StreamUpdate {
            stream: Stream::Imu,
            action: StreamAction::Enable,
        });
        model.unit_transfer(UNIT_UUID, &encode_request(2, enable));
        let pose = |yaw: f64, at_ms| Command::Pose {
            position_m: [0.6, 0.3, -2.0],
            orientation_xyzw: [0.0, (yaw / 2.0).sin(), 0.0, (yaw / 2.0).cos()],
            at_ms,
        };
        let state = |model: &Model| {
            let mut snapshot = Snapshot::default();
            model.publish(&mut snapshot);
            snapshot.units[0].clone()
        };
        let yaw = |model: &Model| {
            let unit = state(model);
            2.0 * unit.orientation_xyzw[1].atan2(unit.orientation_xyzw[3])
        };
        let advance = |model: &mut Model, millis| {
            run(model, Target::default(), Command::Advance { millis });
        };
        // The turn about device Z the reports add up to, integrated the way the hub does.
        let mut previous = None;
        let mut reported = || {
            let mut sum = 0.0;
            while let Ok(transfer) = transfers.try_recv() {
                for message in read_all::<UnitMsg>(&transfer) {
                    let UnitMsg::ImuBatch(batch) = message else {
                        continue;
                    };
                    assert!(previous.is_none_or(|end| end == batch.start()));
                    previous = Some(batch.timestamp);
                    for report in batch.reports() {
                        sum += f64::from(report.gyro.z) * f64::from(report.duration_us) / 1e6;
                    }
                }
            }
            sum
        };
        run(&mut model, Target::default(), pose(0.0, None));
        assert_eq!(state(&model).aim, None);
        advance(&mut model, 200);
        reported();

        let start = model.time_ms;
        run(&mut model, Target::default(), pose(0.1, Some(start + 100)));
        advance(&mut model, 50);
        assert!((yaw(&model) - 0.05).abs() < 1e-9, "{}", yaw(&model));
        // One radian per second about the camera's Y axis is device axis Z, negated.
        let turning = state(&model);
        assert!((turning.gyro[2] + 1.0).abs() < 1e-4, "{:?}", turning.gyro);
        assert!(turning.gyro[0].abs() < 1e-6 && turning.gyro[1].abs() < 1e-6);
        assert!((turning.accel[2] - 9.80665).abs() < 1e-4);
        advance(&mut model, 100);
        assert!((yaw(&model) - 0.1).abs() < 1e-9);
        assert_eq!(state(&model).gyro, [0.0; 3]);
        assert!((reported() + 0.1).abs() < 1e-6);

        // Faster than a hand: the unit waits, then jumps, and the gyro reads nothing.
        let soon = Some(model.time_ms + 10);
        run(&mut model, Target::default(), pose(1.5, soon));
        advance(&mut model, 50);
        assert!((yaw(&model) - 1.5).abs() < 1e-9);
        assert!(reported().abs() < 1e-9);

        // An untimed pose is due now, reached over the time since the last one.
        run(&mut model, Target::default(), pose(1.55, None));
        advance(&mut model, 20);
        assert!((yaw(&model) - 1.55).abs() < 1e-9);
        assert!((reported() + 0.05).abs() < 1e-6);

        // After a pause it is a jump.
        advance(&mut model, 200);
        run(&mut model, Target::default(), pose(1.6, None));
        assert!((yaw(&model) - 1.6).abs() < 1e-9);
        advance(&mut model, 20);
        assert!(reported().abs() < 1e-9);
    }

    #[test]
    fn aiming_stops_a_unit_that_was_turning() {
        let mut model = model();
        let turned = |yaw: f64, at_ms| Command::Pose {
            position_m: [0.6, 0.3, -2.0],
            orientation_xyzw: [0.0, (yaw / 2.0).sin(), 0.0, (yaw / 2.0).cos()],
            at_ms: Some(at_ms),
        };
        let aim = Command::Aim { x: 0.5, y: 0.5 };
        let state = |model: &Model| {
            let mut snapshot = Snapshot::default();
            model.publish(&mut snapshot);
            snapshot.units[0].clone()
        };
        let run = |model: &mut Model, command| run(model, Target::default(), command);
        let aimed = model.world.aim_pose([0.5, 0.5]).unwrap();
        let motion = Command::Motion {
            accel: [0.0, 0.0, 9.8],
            gyro: [0.0, 0.0, 1.0],
        };
        for turn in [vec![motion], vec![turned(0.0, 0), turned(0.2, 200)]] {
            for command in turn {
                run(&mut model, command);
            }
            run(&mut model, Command::Advance { millis: 100 });
            run(&mut model, aim.clone());
            run(&mut model, Command::Advance { millis: 1000 });
            let unit = state(&model);
            assert_eq!(unit.gyro, [0.0; 3]);
            assert_eq!(unit.orientation_xyzw, aimed.orientation_xyzw);
        }

        // An aim between two motion reports: the next one leaves out the turn before it.
        let start = model.time_ms;
        run(&mut model, turned(0.0, start));
        run(&mut model, turned(0.2, start + 200));
        run(&mut model, Command::Advance { millis: 105 });
        assert!(state(&model).gyro[2] < -0.9);
        run(&mut model, aim);
        let hold = Command::Pose {
            position_m: aimed.position_m,
            orientation_xyzw: aimed.orientation_xyzw,
            at_ms: None,
        };
        run(&mut model, hold);
        run(&mut model, Command::Advance { millis: 5 });
        assert_eq!(state(&model).gyro, [0.0; 3]);
    }
}
