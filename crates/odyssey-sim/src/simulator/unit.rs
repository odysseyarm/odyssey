//! A simulated unit: its USB and BLE links, bonds, streams, pose and sensor reports.
//!
//! [`Unit`] answers host requests on whichever link they arrive on, moves along the poses it
//! is given and sends the marker, IMU, impact and battery reports that are due on each clock
//! step.

use std::collections::{BTreeMap, VecDeque};

use nalgebra::{UnitQuaternion, Vector3};
use odyssey_protocol::control::{BondEntry, MAX_BONDS};
use odyssey_protocol::defaults::pag7665;
use odyssey_protocol::image::{
    IMAGE_LEASE_TIMEOUT_MS, ImageCommand, ImageStatus, ImageStatusCode, ImageStreamConfig,
};
use odyssey_protocol::pag7665::{
    AREA_MAX_REGISTERS, AREA_MIN_REGISTERS, CONFIGURED_BANK, EXPOSURE_REGISTER, Exposure,
    FRAME_RATE_REGISTER, GAIN_REGISTER, LIGHT_THRESHOLD_REGISTER,
};
use odyssey_protocol::v1::frame::{Item, Reader};
use odyssey_protocol::v1::rpc::{self, ERROR_KEY};
use odyssey_protocol::v1::{
    BLE_SDU, BondSlot, BondedDevice, CameraConfig, Capabilities, Channel, DeviceKind, Error, Hello,
    HostHello, HostMsg, MAX_RELAYED_TRANSFER, PairingError, PairingResult, Prop, PropId, Request,
    Response, Stream, StreamAction, TransportMode, UnitMsg,
};
use odyssey_protocol::{
    BatteryReport, DeviceName, FirmwareVersion, ImpactReport, ImuBatcher, List, Port, ProductId,
    ReadRegisterResponse, SpotFeature, SpotsReport, USB_INTERFACE_PROTOCOL,
};
use tokio::sync::mpsc;

use super::configs::Configs;
use super::image_stream::ImageSession;
use super::model::{Errors, send};
use super::plant::{EXPOSURE, GAIN, Sensor};
use super::transfer::{ToHost, USB_TRANSFER, encode, pack, relay, unit_channel};
use super::world::World;
use super::{STEP_MS, SensorModel, SimError, Transport, UnitState, Uuid};
use crate::dataset::ScenePose;

pub(crate) type Registers = BTreeMap<(u8, u8), u8>;

const NETCORE: FirmwareVersion = FirmwareVersion::Stable { core: [0, 1, 0] };
const BOOTLOADER: FirmwareVersion = FirmwareVersion::Stable { core: [0, 0, 6] };

const GRAVITY_M_S2: f64 = 9.80665;

/// How long the unit is off the air after a restart or a change of its bonds.
const BLE_RECONNECT_MS: u64 = 10;
/// Untimed poses further apart than this are a series of stops: the unit
/// jumps to each.
const MAX_POSE_INTERVAL_MS: u64 = 100;
const MAX_POSES_AHEAD: usize = 256;
/// Pose changes faster than a hand moves are jumps, not motion.
const MAX_SPIN_RAD_S: f64 = 20.0;
const MAX_SPEED_M_S: f64 = 10.0;

pub(crate) fn reset_registers(sensor_model: SensorModel) -> Registers {
    if sensor_model == SensorModel::Paj7025 {
        // Valid PAJ object-mode configuration before entering image mode.
        return [
            ((0x00, 0x02), 0x25),
            ((0x00, 0x03), 0x70),
            ((0x0c, 0x60), 0xfe),
            ((0x0c, 0x61), 0x0f),
            ((0x0c, 0x62), 0xfe),
            ((0x0c, 0x63), 0x0f),
            ((0x01, 0x0e), 0xe8),
            ((0x01, 0x0f), 0x03),
            ((0x0c, 0x07), 0xa0),
            ((0x0c, 0x08), 0x86),
            ((0x0c, 0x09), 0x01),
            ((0x00, 0x19), 16),
            ((0x00, 0x0b), 0xf4),
            ((0x00, 0x0c), 0x01),
            ((0x0c, 0x46), 10),
            ((0x0c, 0x47), 128),
        ]
        .into_iter()
        .collect();
    }
    // Bank-zero PAG settings loaded by Lite firmware at startup.
    let [area_min_low, area_min_high] = pag7665::AREA_MIN.to_le_bytes();
    let [area_max_low, area_max_high] = pag7665::AREA_MAX.to_le_bytes();
    [
        (EXPOSURE_REGISTER, pag7665::EXPOSURE),
        (GAIN_REGISTER, pag7665::GAIN),
        (LIGHT_THRESHOLD_REGISTER, pag7665::LIGHT_THRESHOLD),
        (AREA_MIN_REGISTERS[0], area_min_low),
        (AREA_MIN_REGISTERS[1], area_min_high),
        (AREA_MAX_REGISTERS[0], area_max_low),
        (AREA_MAX_REGISTERS[1], area_max_high),
        (0x23, pag7665::CIRCLE_R_MIN),
        (0x24, pag7665::CIRCLE_R_MAX),
        (0x77, pag7665::CIRCLE_K_MIN),
        (0x78, pag7665::CIRCLE_K_MAX),
        (FRAME_RATE_REGISTER, pag7665::FRAME_RATE),
    ]
    .into_iter()
    .flat_map(|(address, value)| {
        let configured = matches!(address, EXPOSURE_REGISTER | GAIN_REGISTER)
            .then_some(((CONFIGURED_BANK, address), value));
        core::iter::once(((0, address), value)).chain(configured)
    })
    .collect()
}

/// Device axes are the negated x, z, y of camera axes.
fn device_axes(camera: Vector3<f64>) -> [f32; 3] {
    [-camera.x as f32, -camera.z as f32, -camera.y as f32]
}

/// What the accelerometer reads while the unit is held still: the reaction to
/// gravity, which points along world +Y.
fn resting_accel(pose: &ScenePose) -> [f32; 3] {
    device_axes(
        pose.rotation()
            .inverse_transform_vector(&Vector3::new(0.0, -GRAVITY_M_S2, 0.0)),
    )
}

/// The turn from `from` to `to` as a rotation vector in camera axes.
fn turn(from: &ScenePose, to: &ScenePose) -> Vector3<f64> {
    (from.rotation().inverse() * to.rotation()).scaled_axis()
}

/// Whether a hand can carry the unit from one timed pose to the next. If not,
/// the unit holds still and jumps when the second is due.
fn travels(from: &(u64, ScenePose), to: &(u64, ScenePose)) -> bool {
    // No move takes less than a clock step.
    let dt_s = to.0.saturating_sub(from.0).max(STEP_MS) as f64 / 1000.0;
    let distance = (Vector3::from(to.1.position_m) - Vector3::from(from.1.position_m)).norm();
    turn(&from.1, &to.1).norm() <= MAX_SPIN_RAD_S * dt_s && distance <= MAX_SPEED_M_S * dt_s
}

/// The pose `fraction` of the way from `from` to `to`.
fn between(from: &ScenePose, to: &ScenePose, fraction: f64) -> ScenePose {
    let turned = from.rotation() * UnitQuaternion::from_scaled_axis(turn(from, to) * fraction);
    ScenePose {
        position_m: std::array::from_fn(|i| {
            from.position_m[i] + (to.position_m[i] - from.position_m[i]) * fraction
        }),
        orientation_xyzw: [turned.i, turned.j, turned.k, turned.w],
    }
}

/// Where a posed unit goes: the pose it last reached and the poses ahead,
/// each with the simulator time the unit is there.
struct Course {
    reached: (u64, ScenePose),
    ahead: VecDeque<(u64, ScenePose)>,
}

/// The link a request arrived on, which is where its answer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Link {
    Usb,
    /// Relayed by the dongle the unit is connected to.
    Ble,
}

/// What the host on one link set up. It ends with its connection.
#[derive(Default)]
pub(crate) struct Host {
    /// Whether its `Hello` was compatible.
    pub(crate) negotiated: bool,
    /// Report streams it switched on.
    streams: Vec<Stream>,
    /// Whether it ever switched one on.
    asked: bool,
}

/// What a unit needs from the rest of the model while it handles one event.
pub(crate) struct Io<'a> {
    pub(crate) now_ms: u64,
    /// Endpoint of the dongle the unit is connected to over BLE.
    pub(crate) ble: Option<&'a mpsc::Sender<ToHost>>,
    pub(crate) world: &'a World,
    pub(crate) errors: &'a mut Errors,
}

pub(crate) struct Unit {
    pub(crate) uuid: Uuid,
    pub(crate) name: String,
    pub(crate) plugged: bool,
    pub(crate) usb: Option<mpsc::Sender<ToHost>>,
    pub(crate) usb_generation: u64,
    pub(crate) usb_host: Host,
    /// The `bInterfaceProtocol` of the vendor interface descriptor. 0 is fielded firmware, which
    /// reads no `v1` transfer and sends none.
    pub(crate) interface_protocol: u8,
    /// The protocol version of its firmware.
    pub(crate) protocol: [u16; 3],
    pub(crate) in_range: bool,
    pub(crate) bonded: bool,
    /// The dongle this unit is connected to over BLE.
    pub(crate) link: Option<Uuid>,
    pub(crate) ble_host: Host,
    /// The bond the simulated dongle link uses.
    pub(crate) bond: Option<BondEntry>,
    /// Bonds of other hosts, such as the desktop's own adapter. Together with `bond`
    /// they fill the same `MAX_BONDS` slots the firmware has.
    pub(crate) host_bonds: Vec<BondEntry>,
    pub(crate) pairing_deadline: Option<u64>,
    pub(crate) ble_resume: u64,
    aim: Option<[f32; 2]>,
    pose: ScenePose,
    /// Set while the unit is driven by `Pose`.
    course: Option<Course>,
    /// The turn since the last motion report, as a rotation vector in camera
    /// axes.
    turned: Vector3<f64>,
    accel: [f32; 3],
    gyro: [f32; 3],
    battery_percent: u8,
    charging: bool,
    shots: u64,
    configs: Configs,
    persisted: Configs,
    persisted_auto_exposure: bool,
    registers: Registers,
    persisted_registers: Registers,
    /// Reports to send, in order.
    reports: Vec<UnitMsg>,
    last_shot: Option<u64>,
    last_imu: u64,
    imu: ImuBatcher,
    last_markers: u64,
    last_battery: Option<u64>,
    reboot_at: Option<u64>,
    images: Option<ImageSession>,
    sensor_model: SensorModel,
    image_mode_generation: Option<u32>,
    /// The PAG object-mode plant. PAJ units have none and report ideal points.
    sensor: Option<Sensor>,
}

/// A batcher whose first sample starts when the clock does.
fn running_batcher() -> ImuBatcher {
    let mut batcher = ImuBatcher::default();
    let started = batcher.push(0, Vector3::zeros(), Vector3::zeros());
    debug_assert!(started.is_none());
    batcher
}

impl Unit {
    pub(crate) fn new(uuid: Uuid, sensor_model: SensorModel, world: &World) -> Self {
        let configs = Configs::new(CameraConfig {
            matrix: sensor_model.camera_matrix(),
            distortion: [0.0; 5],
        });
        let mut unit = Self {
            uuid,
            name: "Odyssey Simulator".to_owned(),
            plugged: false,
            usb_generation: 0,
            usb_host: Host::default(),
            interface_protocol: USB_INTERFACE_PROTOCOL,
            protocol: HostHello::TO_TRACKER.protocol,
            in_range: true,
            bonded: false,
            link: None,
            ble_host: Host::default(),
            usb: None,
            bond: None,
            host_bonds: Vec::new(),
            pairing_deadline: None,
            ble_resume: 0,
            aim: Some([0.5, 0.5]),
            pose: ScenePose {
                position_m: [0.0; 3],
                orientation_xyzw: [0.0, 0.0, 0.0, 1.0],
            },
            course: None,
            turned: Vector3::zeros(),
            accel: [0.0; 3],
            gyro: [0.0; 3],
            battery_percent: 100,
            charging: false,
            shots: 0,
            persisted: configs,
            persisted_auto_exposure: false,
            configs,
            registers: reset_registers(sensor_model),
            persisted_registers: reset_registers(sensor_model),
            reports: Vec::new(),
            last_shot: None,
            last_imu: 0,
            imu: running_batcher(),
            last_markers: 0,
            last_battery: None,
            reboot_at: None,
            images: None,
            sensor_model,
            image_mode_generation: None,
            sensor: (sensor_model == SensorModel::Pag7665qn).then(|| Sensor::new(false)),
        };
        unit.accel = resting_accel(&unit.pose);
        unit.follow_screens(world);
        unit
    }

    pub(crate) fn write(&self, state: &mut UnitState) {
        state.uuid = self.uuid;
        state.name.clone_from(&self.name);
        state.usb = self.plugged;
        state.usb_generation = self.usb_generation;
        state.interface_protocol = self.interface_protocol;
        state.ble_in_range = self.in_range;
        state.dongle = self.link;
        state.bonded = self.bonded;
        state.pairing = self.pairing_deadline.is_some();
        state.transport = if self.plugged {
            Transport::Usb
        } else {
            Transport::Ble
        };
        state.aim = self.aim;
        state.position_m = self.pose.position_m;
        state.orientation_xyzw = self.pose.orientation_xyzw;
        state.accel = self.accel;
        state.gyro = self.gyro;
        state.battery_percent = self.battery_percent;
        state.charging = self.charging;
        state.shots = self.shots;
    }

    pub(crate) fn disconnect_usb(&mut self) {
        self.usb = None;
        self.images = None;
    }

    pub(crate) fn set_plugged(&mut self, plugged: bool) {
        if self.plugged != plugged {
            self.plugged = plugged;
            self.reenumerate();
        }
    }

    /// Ends the USB connection, so the host has to open the unit again.
    fn reenumerate(&mut self) {
        self.usb_generation = self.usb_generation.wrapping_add(1);
        self.usb_host = Host::default();
        self.disconnect_usb();
    }

    /// Connects the unit to `dongle` over BLE, or to none, which ends the session of the last one.
    pub(crate) fn set_link(&mut self, dongle: Option<Uuid>) {
        if self.link != dongle {
            self.link = dongle;
            self.ble_host = Host::default();
        }
    }

    /// The link that carries the reports, as in the firmware: USB once its host has switched a
    /// stream on, else that to its dongle.
    fn report_link(&self) -> Option<Link> {
        if self.plugged && self.usb_host.asked {
            Some(Link::Usb)
        } else {
            self.link.map(|_| Link::Ble)
        }
    }

    /// Whether the host that gets the reports switched `stream` on.
    fn streams(&self, stream: Stream) -> bool {
        self.report_link()
            .is_some_and(|link| self.host(link).streams.contains(&stream))
    }

    /// A unit with another descriptor is another firmware, so the host must reopen it.
    pub(crate) fn set_interface_protocol(&mut self, protocol: u8) {
        if self.interface_protocol != protocol {
            self.interface_protocol = protocol;
            self.reenumerate();
        }
    }

    /// A unit with another protocol version is another firmware, so every host must reopen it.
    pub(crate) fn set_protocol(&mut self, protocol: [u16; 3]) {
        if self.protocol != protocol {
            self.protocol = protocol;
            self.ble_host = Host::default();
            self.reenumerate();
        }
    }

    /// Sends one message to the host on `link`. A unit that speaks no protocol 1 sends nothing.
    fn deliver(
        &self,
        message: &UnitMsg,
        link: Link,
        ble: Option<&mpsc::Sender<ToHost>>,
        errors: &mut Errors,
    ) {
        let limit = match link {
            Link::Usb => USB_TRANSFER,
            Link::Ble => MAX_RELAYED_TRANSFER,
        };
        let sent = encode(message, limit)
            .and_then(|transfer| self.send_transfer((unit_channel(message), transfer), link, ble));
        if let Err(error) = sent {
            errors.report(error);
        }
    }

    fn send_transfer(
        &self,
        transfer: ToHost,
        link: Link,
        ble: Option<&mpsc::Sender<ToHost>>,
    ) -> Result<(), SimError> {
        if self.interface_protocol == 0 {
            return Ok(());
        }
        match link {
            Link::Usb => send(self.usb.as_ref(), transfer),
            Link::Ble => relay(self.uuid, transfer, ble),
        }
    }

    fn bond_count(&self) -> usize {
        usize::from(self.bond.is_some()) + self.host_bonds.len()
    }

    /// Forgets every bond, `bond` included.
    pub(crate) fn clear_bonds(&mut self) {
        self.bond = None;
        self.host_bonds.clear();
    }

    fn bond_slots(&self) -> List<BondSlot, MAX_BONDS> {
        let mut slots = List::default();
        for entry in self.bond.iter().chain(&self.host_bonds) {
            let connected = self.link == Some(entry.bd_addr);
            // At most MAX_BONDS bonds are ever stored, so the push cannot overflow.
            let _ = slots.0.push(BondSlot {
                addr: entry.bd_addr,
                connected,
            });
        }
        slots
    }

    fn add_bond(&mut self, entry: BondEntry) -> Result<(), Error> {
        if self.bond.is_none_or(|bond| bond.bd_addr == entry.bd_addr) {
            self.bond = Some(entry);
        } else if let Some(existing) = self
            .host_bonds
            .iter_mut()
            .find(|bond| bond.bd_addr == entry.bd_addr)
        {
            *existing = entry;
        } else if self.bond_count() < MAX_BONDS {
            self.host_bonds.push(entry);
        } else {
            return Err(Error::Failed);
        }
        Ok(())
    }

    fn remove_bond(&mut self, addr: Uuid) -> Result<(), Error> {
        if self.bond.is_some_and(|bond| bond.bd_addr == addr) {
            self.bond = None;
        } else if let Some(index) = self.host_bonds.iter().position(|bond| bond.bd_addr == addr) {
            self.host_bonds.remove(index);
        } else {
            return Err(Error::InvalidArgument);
        }
        Ok(())
    }

    /// Tells the USB host how a pairing attempt ended, as the unsolicited message the firmware
    /// sends.
    pub(crate) fn pairing_result(
        &self,
        result: Result<BondedDevice, PairingError>,
        errors: &mut Errors,
    ) {
        let message = UnitMsg::PairingResult(PairingResult { result });
        self.deliver(&message, Link::Usb, None, errors);
    }

    pub(crate) fn cancel_pairing(&mut self, error: PairingError, errors: &mut Errors) {
        if self.pairing_deadline.take().is_some() {
            self.pairing_result(Err(error), errors);
        }
    }

    /// Keeps an aimed unit in front of its point when the screens change.
    pub(crate) fn follow_screens(&mut self, world: &World) {
        if let Some(aim) = self.aim
            && let Some(pose) = world.aim_pose(aim)
        {
            self.accel = resting_accel(&pose);
            self.pose = pose;
        }
    }

    pub(crate) fn aim(&mut self, x: f32, y: f32, io: &mut Io<'_>) -> Result<(), SimError> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(SimError::InvalidInput(
                "aim must be finite and normalized to [0, 1]",
            ));
        }
        let pose = io
            .world
            .aim_pose([x, y])
            .ok_or(SimError::InvalidInput("there is no screen to aim at"))?;
        self.aim = Some([x, y]);
        self.accel = resting_accel(&pose);
        self.pose = pose;
        self.course = None;
        self.gyro = [0.0; 3];
        self.turned = Vector3::zeros();
        self.emit_markers(io);
        Ok(())
    }

    /// Queues `pose` for `at_ms`, or for the current time. The unit moves there over the
    /// clock steps between, so its markers always agree with its gyro.
    pub(crate) fn set_pose(
        &mut self,
        pose: ScenePose,
        at_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<(), SimError> {
        if !pose.is_valid() {
            return Err(SimError::InvalidInput(
                "a pose needs a finite position and a unit quaternion",
            ));
        }
        self.aim = None;
        let here = (now_ms, self.pose.clone());
        let course = self.course.get_or_insert_with(|| Course {
            reached: here.clone(),
            ahead: VecDeque::new(),
        });
        if course.ahead.is_empty() {
            let paused = now_ms.saturating_sub(course.reached.0) > MAX_POSE_INTERVAL_MS;
            if at_ms.is_none() && paused {
                course.reached = (now_ms, pose.clone());
                self.accel = resting_accel(&pose);
                self.pose = pose;
                return Ok(());
            }
            // A unit at rest sets off now, not when it stopped.
            if at_ms.is_some() {
                course.reached = here;
            }
        }
        let at_ms = at_ms.unwrap_or(now_ms).max(now_ms);
        while course.ahead.back().is_some_and(|(at, _)| *at >= at_ms) {
            course.ahead.pop_back();
        }
        if course.ahead.len() >= MAX_POSES_AHEAD {
            return Err(SimError::InvalidInput("too many poses ahead of the clock"));
        }
        course.ahead.push_back((at_ms, pose));
        Ok(())
    }

    pub(crate) fn set_motion(&mut self, accel: [f32; 3], gyro: [f32; 3]) -> Result<(), SimError> {
        if accel.iter().chain(gyro.iter()).any(|v| !v.is_finite()) {
            return Err(SimError::InvalidInput("motion must contain finite values"));
        }
        self.accel = accel;
        self.gyro = gyro;
        self.course = None;
        Ok(())
    }

    pub(crate) fn shot(&mut self, io: &mut Io<'_>) {
        if self.last_shot.is_none_or(|time| {
            io.now_ms.saturating_sub(time) >= u64::from(self.configs.suppress_ms)
        }) {
            self.last_shot = Some(io.now_ms);
            self.shots = self.shots.wrapping_add(1);
            let report = ImpactReport {
                timestamp: timestamp(io.now_ms),
            };
            self.report(UnitMsg::ImpactReport(report), Stream::Impact);
            self.send_reports(io);
        }
    }

    pub(crate) fn set_battery(
        &mut self,
        percent: u8,
        charging: bool,
        io: &mut Io<'_>,
    ) -> Result<(), SimError> {
        if percent > 100 {
            return Err(SimError::InvalidInput(
                "battery percent must not exceed 100",
            ));
        }
        self.battery_percent = percent;
        self.charging = charging;
        self.emit_battery(io.now_ms);
        self.send_reports(io);
        Ok(())
    }

    fn persist(&mut self) {
        self.persisted = self.configs;
        self.persisted_auto_exposure = self.sensor.as_ref().is_some_and(Sensor::adaptive);
        self.persisted_registers = self.registers.clone();
        if self.sensor.is_some() {
            for address in [EXPOSURE_REGISTER, GAIN_REGISTER] {
                self.persisted_registers
                    .insert((0, address), self.registers[&(CONFIGURED_BANK, address)]);
            }
        }
    }

    fn product_id(&self) -> ProductId {
        match self.sensor_model {
            SensorModel::Pag7665qn => ProductId::AtsPro,
            SensorModel::Paj7025 => ProductId::AtsLite,
        }
    }

    const fn firmware_version(&self) -> FirmwareVersion {
        FirmwareVersion::Stable {
            core: match self.sensor_model {
                SensorModel::Pag7665qn => [0, 1, 24],
                SensorModel::Paj7025 => [0, 1, 25],
            },
        }
    }

    /// Features the simulated firmware has. No OTA: the simulator has no update slot to stage
    /// an image in.
    fn capabilities(&self) -> Capabilities {
        let common = Capabilities::BATTERY_STREAM
            | Capabilities::NETCORE_VERSION
            | Capabilities::AUTO_TRANSPORT
            | Capabilities::BOOTLOADER_VERSION
            | Capabilities::BOND_MANAGEMENT
            | Capabilities::DERIVED_BLE_ADDRESS
            | Capabilities::DEVICE_CONTROL
            | Capabilities::FIRMWARE_IDENTITY;
        match self.sensor_model {
            SensorModel::Pag7665qn => common | Capabilities::MARKER_HINT,
            SensorModel::Paj7025 => common,
        }
    }

    fn hello(&self, link: Link) -> Hello {
        let max_message = match link {
            Link::Usb => USB_TRANSFER,
            Link::Ble => BLE_SDU,
        };
        let mut hello = Hello::new(
            DeviceKind::Tracker,
            self.product_id() as u16,
            self.uuid,
            self.firmware_version(),
            self.capabilities(),
            max_message as u16,
        );
        hello.protocol = self.protocol;
        hello.netcore_version = NETCORE;
        hello.bootloader_version = BOOTLOADER;
        hello
    }

    fn host(&self, link: Link) -> &Host {
        match link {
            Link::Usb => &self.usb_host,
            Link::Ble => &self.ble_host,
        }
    }

    fn host_mut(&mut self, link: Link) -> &mut Host {
        match link {
            Link::Usb => &mut self.usb_host,
            Link::Ble => &mut self.ble_host,
        }
    }

    fn prop(&self, id: PropId) -> Result<Prop, Error> {
        Ok(match id {
            PropId::Uuid => Prop::Uuid(self.uuid),
            PropId::ProductId => Prop::ProductId(self.product_id() as u16),
            PropId::Name => Prop::Name(DeviceName::from_str_lossy(&self.name)),
            PropId::NetCoreVersion => Prop::NetCoreVersion(NETCORE),
            PropId::BootloaderVersion => Prop::BootloaderVersion(BOOTLOADER),
            PropId::FirmwareVersion => Prop::FirmwareVersion(self.firmware_version()),
            PropId::Unknown(_) => return Err(Error::Unsupported),
        })
    }

    /// The transfer a host sent on `link`: USB bulk, or relayed by the dongle.
    pub(crate) fn transfer(&mut self, bytes: &[u8], link: Link, io: &mut Io<'_>) {
        let reachable = match link {
            Link::Usb => self.plugged,
            Link::Ble => self.link.is_some(),
        };
        if self.interface_protocol == 0 || !reachable {
            return;
        }
        for item in Reader::<HostMsg>::new(Channel::Control, bytes) {
            match item {
                Item::Message(HostMsg::Request { id, body }) => self.request(id, body, link, io),
                Item::Undecodable(id) => {
                    self.answer(id, ERROR_KEY, Err(Error::Unsupported), link, io);
                }
                Item::Unknown(tag) => io.errors.unsupported(("unknown host message", tag)),
                Item::Malformed(_) => io
                    .errors
                    .report(SimError::InvalidInput("malformed host message")),
            }
        }
    }

    fn answer(
        &self,
        id: u16,
        key: rpc::WireKey,
        result: Result<Response, Error>,
        link: Link,
        io: &mut Io<'_>,
    ) {
        let message = UnitMsg::Response { id, key, result };
        self.deliver(&message, link, io.ble, io.errors);
    }

    fn request(&mut self, id: u16, body: Request, link: Link, io: &mut Io<'_>) {
        let key = body.key();
        let mut follow_up = None;
        let result = if matches!(&body, Request::Hello(_)) || self.host(link).negotiated {
            self.handle_request(body, link, io.now_ms, &mut follow_up, io.errors)
        } else {
            Err(Error::Unsupported)
        };
        self.answer(id, key, result, link, io);
        if let Some(message) = follow_up {
            self.deliver(&message, link, io.ble, io.errors);
        }
    }

    fn handle_request(
        &mut self,
        request: Request,
        link: Link,
        now_ms: u64,
        follow_up: &mut Option<UnitMsg>,
        errors: &mut Errors,
    ) -> Result<Response, Error> {
        Ok(match request {
            Request::SupportedEndpoints => {
                let excluded = [
                    rpc::endpoint_key::<rpc::tracker_endpoints::VendorEp>(),
                    rpc::endpoint_key::<rpc::tracker_endpoints::OtaEp>(),
                    rpc::endpoint_key::<rpc::tracker_endpoints::NrfDfuEp>(),
                    rpc::endpoint_key::<rpc::tracker_endpoints::PowerOffEp>(),
                ];
                let pag7665 = [
                    rpc::endpoint_key::<rpc::tracker_endpoints::MarkerHintEp>(),
                    Request::GetAutoExposure.key(),
                    Request::SetAutoExposure(false).key(),
                    rpc::endpoint_key::<rpc::tracker_endpoints::SetTrackingExposureEp>(),
                ];
                let mut supported = List::default();
                for endpoint in rpc::TRACKER_ENDPOINT_KEYS {
                    if !excluded.contains(endpoint)
                        && (self.sensor.is_some() || !pag7665.contains(endpoint))
                    {
                        let _ = supported.0.push(*endpoint);
                    }
                }
                Response::SupportedEndpoints(supported)
            }
            Request::Hello(host) => {
                let hello = self.hello(link);
                self.host_mut(link).negotiated = hello.accepts(&host);
                Response::Hello(hello)
            }
            Request::ReadProp(id) => Response::Prop(self.prop(id)?),
            Request::GetTransportMode
            | Request::SetTransportMode(TransportMode::Usb | TransportMode::Ble) => {
                Response::TransportMode(if self.plugged {
                    TransportMode::Usb
                } else {
                    TransportMode::Ble
                })
            }
            Request::ReadConfig(id) => Response::Config(self.configs.read(id)?),
            Request::WriteConfig(value) => {
                self.configs.write(value);
                Response::Ok
            }
            Request::GetAutoExposure => {
                Response::AutoExposure(self.sensor.as_ref().ok_or(Error::Unsupported)?.adaptive())
            }
            Request::SetAutoExposure(enabled) => {
                let sensor = self.sensor.as_mut().ok_or(Error::Unsupported)?;
                sensor.set_adaptive(enabled, &mut self.registers);
                Response::Ok
            }
            Request::SetTrackingExposure(pair) => {
                let Some(sensor) = self.sensor.as_mut() else {
                    return Err(Error::Unsupported);
                };
                if !sensor.set_tracking_exposure(&mut self.registers, pair) {
                    return Err(Error::InvalidArgument);
                }
                Response::Ok
            }
            Request::FlashSettings => {
                self.persist();
                Response::Ok
            }
            Request::SetName(name) => {
                name.as_str().clone_into(&mut self.name);
                Response::Ok
            }
            Request::CancelPairing => {
                // Whoever asks gets the result, also when no window was open.
                self.pairing_deadline = None;
                *follow_up = Some(UnitMsg::PairingResult(PairingResult {
                    result: Err(PairingError::Cancelled),
                }));
                Response::Ok
            }
            Request::StartPairing(start) => {
                // A repeated request only restarts the timeout.
                if self.pairing_deadline.is_none() && self.bond_count() >= MAX_BONDS {
                    *follow_up = Some(UnitMsg::PairingResult(PairingResult {
                        result: Err(PairingError::BondsFull),
                    }));
                } else {
                    self.pairing_deadline =
                        Some(now_ms.saturating_add(u64::from(start.timeout_ms)));
                }
                Response::Ok
            }
            Request::ClearBonds => {
                self.clear_bonds();
                self.ble_resume = now_ms.saturating_add(BLE_RECONNECT_MS);
                Response::Ok
            }
            Request::AddBond(record) => {
                let result = self.add_bond(BondEntry::from(record));
                self.ble_resume = now_ms.saturating_add(BLE_RECONNECT_MS);
                result?;
                Response::Ok
            }
            Request::ListBonds => Response::Bonds(self.bond_slots()),
            Request::RemoveBond(bond) => {
                self.remove_bond(bond.addr)?;
                self.ble_resume = now_ms.saturating_add(BLE_RECONNECT_MS);
                Response::Ok
            }
            Request::Reboot => {
                self.reboot_at = Some(now_ms.saturating_add(50));
                Response::Ok
            }
            Request::StreamUpdate(update) => {
                let has_spots = self.sensor.is_some();
                let host = self.host_mut(link);
                match update.action {
                    StreamAction::DisableAll => host.streams.clear(),
                    StreamAction::Enable | StreamAction::Disable => {
                        match update.stream {
                            Stream::Unknown(_) => return Err(Error::Unsupported),
                            Stream::Spots if !has_spots => {
                                return Err(Error::Unsupported);
                            }
                            _ => {}
                        }
                        host.streams.retain(|stream| *stream != update.stream);
                        if update.action == StreamAction::Enable {
                            host.streams.push(update.stream);
                            host.asked = true;
                        }
                    }
                    StreamAction::Unknown(_) => return Err(Error::Unsupported),
                }
                Response::Ok
            }
            Request::WriteRegister(mut register) => {
                if self.sensor.is_some() {
                    if register.port != Port::Nf || register.bank == CONFIGURED_BANK {
                        return Err(Error::InvalidArgument);
                    }
                    if (register.bank, register.address) == EXPOSURE {
                        register.data = Exposure::from_register(register.data).register();
                    }
                    if [EXPOSURE, GAIN].contains(&(register.bank, register.address)) {
                        self.registers
                            .insert((CONFIGURED_BANK, register.address), register.data);
                    }
                }
                self.registers
                    .insert((register.bank, register.address), register.data);
                if let Some(sensor) = &mut self.sensor {
                    sensor.register_written(register.bank, register.address, &self.registers);
                }
                Response::Ok
            }
            Request::ReadRegister(register) => {
                if self.sensor.is_some() {
                    match (register.port, register.bank, register.address) {
                        (Port::Wf, CONFIGURED_BANK, EXPOSURE_REGISTER | GAIN_REGISTER) => {}
                        (Port::Wf, ..) | (_, CONFIGURED_BANK, _) => {
                            return Err(Error::InvalidArgument);
                        }
                        _ => {}
                    }
                }
                let data = self
                    .registers
                    .get(&(register.bank, register.address))
                    .copied()
                    .unwrap_or(0);
                Response::Register(ReadRegisterResponse {
                    bank: register.bank,
                    address: register.address,
                    data,
                })
            }
            Request::MarkerHint(hint) => {
                let Some(sensor) = &mut self.sensor else {
                    errors.unsupported(hint);
                    return Err(Error::Unsupported);
                };
                match hint.validate() {
                    Ok(()) => sensor.hint(hint.points(), now_ms, hint.brightness),
                    Err(_) => errors.report(SimError::InvalidInput("malformed marker hint")),
                }
                Response::Ok
            }
            Request::ImageCommand(command) => {
                *follow_up = self
                    .image_command(command, link, now_ms)
                    .map(UnitMsg::ImageStatus);
                Response::Ok
            }
            Request::Vendor(vendor) => {
                errors.unsupported(vendor);
                return Err(Error::Unsupported);
            }
            // No update slot to stage an image in, and no power switch to cut.
            Request::Ota(_)
            | Request::NrfDfu(_)
            | Request::PowerOff
            | Request::SetTransportMode(TransportMode::Unknown(_)) => {
                return Err(Error::Unsupported);
            }
        })
    }

    /// `None` for Renew, which firmware never reports on.
    fn image_command(
        &mut self,
        command: ImageCommand,
        link: Link,
        now_ms: u64,
    ) -> Option<ImageStatus> {
        let ble = link == Link::Ble;
        let (generation, status) = match command {
            ImageCommand::Renew { generation } => {
                if !ble
                    && let Some(session) = &mut self.images
                    && session.generation == generation
                {
                    session.lease_until_ms = now_ms.saturating_add(IMAGE_LEASE_TIMEOUT_MS);
                }
                return None;
            }
            ImageCommand::Start { generation, config } => {
                let status = if ble {
                    ImageStatusCode::UsbRequired
                } else if self.sensor_model == SensorModel::Pag7665qn && config.camera != Port::Nf {
                    ImageStatusCode::UnsupportedCamera
                } else if !ImageStreamConfig::FPS.contains(&config.fps) {
                    ImageStatusCode::CaptureError
                } else if self.images.is_some() {
                    ImageStatusCode::Busy
                } else if self.image_mode_generation.is_some() {
                    ImageStatusCode::RebootRequired
                } else {
                    if self.sensor_model == SensorModel::Paj7025 {
                        self.image_mode_generation = Some(generation);
                    }
                    self.images = Some(ImageSession::new(
                        generation,
                        config,
                        self.sensor_model,
                        now_ms.saturating_add(IMAGE_LEASE_TIMEOUT_MS),
                    ));
                    ImageStatusCode::Started
                };
                (generation, status)
            }
            ImageCommand::Stop { generation } => {
                let status = if ble {
                    ImageStatusCode::UsbRequired
                } else {
                    if self
                        .images
                        .as_ref()
                        .is_some_and(|session| session.generation == generation)
                    {
                        self.images = None;
                    }
                    if self.image_mode_generation == Some(generation) {
                        ImageStatusCode::RebootRequired
                    } else {
                        ImageStatusCode::Stopped
                    }
                };
                (generation, status)
            }
        };
        Some(ImageStatus { generation, status })
    }

    /// Moves the unit and its timers forward to `now_ms`.
    pub(crate) fn advance(&mut self, dt_s: f64, now_ms: u64, errors: &mut Errors) {
        if let Some(course) = &mut self.course {
            let mut from = self.pose.clone();
            while course.ahead.front().is_some_and(|(at, _)| *at <= now_ms) {
                let Some(next) = course.ahead.pop_front() else {
                    break;
                };
                if travels(&course.reached, &next) {
                    self.turned += turn(&from, &next.1);
                }
                from = next.1.clone();
                course.reached = next;
            }
            let pose = match course.ahead.front() {
                Some(next) if travels(&course.reached, next) => {
                    let span = (next.0 - course.reached.0) as f64;
                    let gone = now_ms.saturating_sub(course.reached.0) as f64;
                    between(&course.reached.1, &next.1, gone / span)
                }
                _ => course.reached.1.clone(),
            };
            self.turned += turn(&from, &pose);
            self.accel = resting_accel(&pose);
            self.pose = pose;
        } else if self
            .gyro
            .iter()
            .any(|value| !value.is_finite() || value.abs() > 0.0)
        {
            let [x, y, z] = self.gyro.map(f64::from);
            let turned = self.pose.rotation()
                * UnitQuaternion::from_scaled_axis(Vector3::new(-x, -z, -y) * dt_s);
            self.pose.orientation_xyzw = [turned.i, turned.j, turned.k, turned.w];
        }
        if self
            .pairing_deadline
            .is_some_and(|deadline| deadline <= now_ms)
        {
            self.cancel_pairing(PairingError::Timeout, errors);
        }
        if self.reboot_at.is_some_and(|deadline| deadline <= now_ms) {
            self.restart(now_ms);
        }
    }

    /// What a reset of the firmware does: only saved settings remain, and both links close.
    fn restart(&mut self, now_ms: u64) {
        self.reboot_at = None;
        self.configs = self.persisted;
        if let Some(sensor) = &mut self.sensor {
            sensor.restart(self.persisted_auto_exposure);
        }
        self.registers = self.persisted_registers.clone();
        self.reports.clear();
        self.image_mode_generation = None;
        self.pairing_deadline = None;
        self.reenumerate();
        self.ble_resume = now_ms.saturating_add(BLE_RECONNECT_MS);
    }

    /// Sends the periodic reports that are due.
    pub(crate) fn emit(&mut self, io: &mut Io<'_>) {
        let now_ms = io.now_ms;
        self.sample_imu(io.now_ms);
        if now_ms.saturating_sub(self.last_markers) >= 10 {
            self.emit_markers(io);
        }
        if self
            .last_battery
            .is_none_or(|last| now_ms.saturating_sub(last) >= 1000)
        {
            self.emit_battery(now_ms);
        }
        if self.sensor_model == SensorModel::Pag7665qn
            && let Some(images) = &self.images
            && now_ms >= images.lease_until_ms
        {
            let expired = UnitMsg::ImageStatus(ImageStatus {
                generation: images.generation,
                status: ImageStatusCode::LeaseExpired,
            });
            self.images = None;
            self.deliver(&expired, Link::Usb, None, io.errors);
        }
        if let Some(images) = &mut self.images
            && self
                .usb
                .as_ref()
                .is_none_or(|sender| !images.tick(now_ms, sender))
        {
            self.images = None;
        }
        self.send_reports(io);
    }

    /// Queues a stream report, if the host enabled `stream`.
    fn report(&mut self, message: UnitMsg, stream: Stream) {
        if self.streams(stream) {
            self.reports.push(message);
        }
    }

    /// Sends the queued reports to the host that gets them.
    fn send_reports(&mut self, io: &mut Io<'_>) {
        let reports = std::mem::take(&mut self.reports);
        let Some(link) = self.report_link() else {
            return;
        };
        if !self.host(link).negotiated {
            return;
        }
        let sent = pack(reports).and_then(|transfers| {
            transfers.into_iter().try_for_each(|transfer| {
                self.send_transfer((Channel::Data, transfer), link, io.ble)
            })
        });
        if let Err(error) = sent {
            io.errors.report(error);
        }
    }

    /// Samples the motion once per millisecond since the last call, and queues the batches that
    /// are due.
    fn sample_imu(&mut self, now_ms: u64) {
        let elapsed_ms = now_ms.saturating_sub(self.last_imu);
        if elapsed_ms == 0 {
            return;
        }
        // A posed unit reports the turn it made since its last sample, so the
        // reports add up to the pose its markers show.
        let turned = std::mem::take(&mut self.turned);
        if self.course.is_some() {
            self.gyro = device_axes(turned / (elapsed_ms as f64 / 1000.0));
        }
        for sampled_ms in self.last_imu + 1..=now_ms {
            let batch = self
                .imu
                .push(timestamp(sampled_ms), self.accel.into(), self.gyro.into());
            if let Some(batch) = batch
                && self.image_mode_generation.is_none()
            {
                self.report(UnitMsg::ImuBatch(batch), Stream::Imu);
            }
        }
        self.last_imu = now_ms;
    }

    fn emit_markers(&mut self, io: &mut Io<'_>) {
        self.last_markers = io.now_ms;
        if self.images.is_some() || self.image_mode_generation.is_some() {
            return;
        }
        let camera = self.configs.camera_nf;
        let spots = self.streams(Stream::Spots);
        let report = match &mut self.sensor {
            Some(sensor) => {
                let markers =
                    io.world
                        .targets(&self.pose, &camera, self.sensor_model.report_grid());
                let diagnostic = spots.then(|| SpotsReport {
                    exposure: Exposure::from_register(self.registers[&EXPOSURE]).steps(),
                    gain: self.registers[&GAIN],
                    spots: List::default(),
                });
                // The sensor drops frames while it re-enters Object mode after an exposure write.
                let Some(frame) = sensor.frame(&mut self.registers, io.now_ms, &markers) else {
                    return;
                };
                if let Some(mut diagnostic) = diagnostic {
                    for detection in &frame.spots {
                        let spot = &detection.spot;
                        diagnostic
                            .spots
                            .0
                            .push(SpotFeature {
                                x: spot.x,
                                y: spot.y,
                                area: spot.area,
                                avg: spot.avg,
                                is_circle: spot.is_circle,
                            })
                            .expect("the plant limits each frame to 16 detections");
                    }
                    self.report(UnitMsg::SpotsReport(diagnostic), Stream::Spots);
                }
                frame.report(timestamp(io.now_ms))
            }
            None => io.world.markers(
                timestamp(io.now_ms),
                &self.pose,
                &camera,
                self.sensor_model.report_grid(),
            ),
        };
        // As in the firmware, a frame goes out with the motion up to it.
        if self.streams(Stream::Markers)
            && let Some(batch) = self.imu.take()
        {
            self.report(UnitMsg::ImuBatch(batch), Stream::Imu);
        }
        self.report(UnitMsg::from(report), Stream::Markers);
    }

    fn emit_battery(&mut self, now_ms: u64) {
        self.last_battery = Some(now_ms);
        let report = BatteryReport {
            percent: self.battery_percent,
            charging: self.charging,
        };
        self.report(UnitMsg::BatteryReport(report), Stream::Battery);
    }
}

fn timestamp(now_ms: u64) -> u32 {
    now_ms.wrapping_mul(1000) as u32
}

#[cfg(test)]
mod tests;
