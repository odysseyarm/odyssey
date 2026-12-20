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

use super::dongle::Dongle;
use super::unit::{Io, Link, Unit};
use super::world::World;
use super::{
    Command, DONGLE_UUID, SensorModel, SimError, Snapshot, Target, UNIT_UUID, Uuid, is_simulated,
};
use crate::dataset::ScenePose;

const MAX_UNITS: usize = 32;
const MAX_DONGLES: usize = 8;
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
        if self.units.contains_key(&uuid) || self.dongles.contains_key(&uuid) {
            return Err(SimError::InvalidInput("the address is already in use"));
        }
        Ok(())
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
                    dongle.request(id, body, self.time_ms, &mut self.errors);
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
                    unit.pairing_deadline = None;
                    unit.clear_bonds();
                }
                if let Some(dongle) = self.dongles.get_mut(&dongle) {
                    dongle.pairing_deadline = None;
                    dongle.bonds.clear();
                    dongle.bond_names.clear();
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
                self.on_unit(target, |unit, io| unit.set_motion(accel, gyro, io))??;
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
                    self.tick(self.time_ms.saturating_add(10).min(end));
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
            if !dongle.has_room_for(unit.uuid) {
                let full = DongleToHost::PairingResult(PairingResult {
                    result: Err(PairingError::BondsFull),
                });
                dongle.emit(&full, &mut self.errors);
                continue;
            }
            let bond = |peer| BondEntry {
                bd_addr: peer,
                ltk: BOND_KEY,
                security_level: 2,
                is_bonded: true,
                irk: None,
            };
            unit.pairing_deadline = None;
            unit.bond = Some(bond(dongle.uuid));
            dongle.bonds.insert(unit.uuid, bond(unit.uuid));
            let name = DeviceName::from_str_lossy(&unit.name);
            dongle.bond_names.insert(unit.uuid, name.clone());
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
        for unit in self.units.values_mut() {
            let dongle = unit
                .bond
                .as_ref()
                .filter(|ours| ours.is_bonded)
                .and_then(|ours| {
                    self.dongles.get(&ours.bd_addr).filter(|dongle| {
                        dongle
                            .bonds
                            .get(&unit.uuid)
                            .is_some_and(|theirs| theirs.is_bonded && theirs.ltk == ours.ltk)
                    })
                });
            unit.bonded = dongle.is_some();
            let link = dongle
                .filter(|dongle| unit.in_range && dongle.plugged && self.time_ms >= unit.ble_resume)
                .map(|dongle| dongle.uuid);
            if unit.link != link {
                unit.ble_negotiated = false;
                unit.link = link;
            }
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
        for dongle in self.dongles.values_mut() {
            if dongle
                .pairing_deadline
                .is_some_and(|deadline| deadline <= time)
            {
                dongle.cancel_pairing(PairingError::Timeout, &mut self.errors);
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
    use odyssey_protocol::accessory::{self, Profile};
    use odyssey_protocol::image::{ImageCommand, ImageStatusCode, ImageStreamConfig};
    use odyssey_protocol::v1::{
        BLE_SDU, Capabilities, DONGLE_RX, DeviceKind, DongleRequest, DongleResponse, HostHello,
        Request, Response, Stream, StreamAction, StreamUpdate, UnitMsg,
    };
    use odyssey_protocol::{List, Port};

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

    fn host_hello() -> HostHello {
        HostHello::CURRENT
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
                            bridge.request(id, body, model.time_ms, &mut model.errors);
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
        let hello = dongle_request(1, DongleRequest::Hello(host_hello()));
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
        assert_eq!(hello.protocol, odyssey_protocol::DEVICE_PROTOCOL);
        assert_eq!(usize::from(hello.max_message), DONGLE_RX);
    }

    #[test]
    fn dongle_advertises_its_family_but_refuses_control_until_compatible() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        for protocol in [[0, 7, 9], [0, 9, 0]] {
            let request = DongleRequest::Hello(HostHello { protocol });
            model.mux_transfer(DONGLE_UUID, &dongle_request(1, request));
            assert!(matches!(
                from_dongle(&mut transfers).as_slice(),
                [DongleToHost::Response {
                    key: odyssey_protocol::v1::rpc::DONGLE_HELLO_KEY,
                    result: Ok(DongleResponse::Hello(hello)),
                    ..
                }] if hello.protocol == odyssey_protocol::DEVICE_PROTOCOL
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
            &dongle_request(3, DongleRequest::Hello(host_hello())),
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
            &dongle_request(1, DongleRequest::Hello(host_hello())),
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
        let hello = dongle_request(1, DongleRequest::Hello(host_hello()));
        model.mux_transfer(DONGLE_UUID, &hello);
        silent.try_recv().unwrap_err();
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

    #[test]
    fn tracker_only_dongle_rejects_accessory_commands_without_timeout() {
        let mut model = model();
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(host_hello())),
        );
        from_dongle(&mut transfers);
        let address = [2, 0, 0, 0, 0, 1];
        let commands = [
            accessory::Command::Capabilities(),
            accessory::Command::Scan { enabled: true },
            accessory::Command::Connect {
                address,
                profile: Profile::MarkerControlBoard,
                enroll: true,
            },
            accessory::Command::Disconnect { address },
            accessory::Command::MarkerDemand {
                address,
                active: true,
            },
            accessory::Command::MarkerMode {
                address,
                mode: odyssey_protocol::marker_control::Mode::Auto,
            },
        ];
        for (request_id, command) in (1_u16..).zip(commands) {
            // The completion carries the accessory request's own id, not the wire request id.
            let id = u32::from(request_id) * 7;
            let request = accessory::Request { id, command };
            let transfer = dongle_request(request_id, DongleRequest::Accessory(request));
            model.mux_transfer(DONGLE_UUID, &transfer);
            let messages = from_dongle(&mut transfers);
            let [
                DongleToHost::Response {
                    id: answered,
                    result: Ok(DongleResponse::Ok),
                    ..
                },
                DongleToHost::AccessoryCompletion(completion),
            ] = messages.as_slice()
            else {
                panic!("accessory request must be queued and completed: {messages:?}");
            };
            assert_eq!(*answered, request_id, "{command:?}");
            assert_eq!(completion.id, id, "{command:?}");
            assert_eq!(
                completion.result,
                Err(accessory::Error::Unsupported),
                "{command:?}"
            );
        }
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
            &dongle_request(1, DongleRequest::Hello(host_hello())),
        );
        from_dongle(&mut transfers);

        let hello = relay_to_unit(1, Request::Hello(host_hello()));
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
                .any(|message| matches!(message, (Channel::Data, UnitMsg::ImuReport(_)))),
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
    fn a_transfer_for_a_unit_that_is_not_connected_is_dropped() {
        let (errors, mut reported) = broadcast::channel(16);
        let mut model = Model::new(errors, SensorModel::default());
        let mut transfers = plugged_dongle(&mut model);
        model.mux_transfer(
            DONGLE_UUID,
            &dongle_request(1, DongleRequest::Hello(host_hello())),
        );
        from_dongle(&mut transfers);
        let hello = relay_to_unit(1, Request::Hello(host_hello()));
        model.mux_transfer(DONGLE_UUID, &hello);
        assert!(from_dongle(&mut transfers).is_empty());
        assert!(matches!(reported.try_recv(), Ok(SimError::Unsupported(_))));
    }

    #[test]
    fn each_unit_connects_to_the_dongle_it_last_paired_with() {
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
        assert_eq!(connected(&model, DONGLE_UUID), [UNIT_UUID, second_unit]);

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
        model.unit_transfer(UNIT_UUID, &encode_request(1, Request::Hello(host_hello())));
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
                    if let UnitMsg::ImuReport(report) = message {
                        if let Some(at) = previous {
                            sum +=
                                f64::from(report.gyro.z) * f64::from(report.timestamp - at) / 1e6;
                        }
                        previous = Some(report.timestamp);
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
}
