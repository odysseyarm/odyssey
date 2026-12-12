//! Traits each board crate (legacy-vm, legacy-atslite) implements so the core
//! logic here stays board-independent.
use crate::odyssey_protocol::FirmwareVersionString;
use crate::odyssey_protocol::v1::{Capabilities, HostMsg, Request, UnitMsg};

/// One IMU sample.
#[derive(Debug)]
pub struct ImuData {
    pub accel: [i32; 3],
    pub gyro: [i32; 3],
    pub timestamp_micros: u32,
}

pub trait Imu {
    type Error: core::fmt::Debug;
    type Interrupt;

    /// Reads accel, gyro and a timestamp. The timestamp is in microseconds and
    /// may wrap, so compare it with wrapping arithmetic.
    fn read_data(&mut self) -> impl Future<Output = Result<ImuData, Self::Error>>;

    /// Whether another captured sample can be read without waiting for an interrupt.
    fn has_pending_data(&self) -> bool {
        false
    }
}

pub trait ImuInterrupt {
    fn wait(&mut self) -> impl Future<Output = ()>;
}

/// BLE L2CAP channels. Boards without BLE (the VM) supply a mock that never
/// receives and drops what it sends.
pub trait L2capChannels: Sized {
    type Receiver: L2capReceiver;
    type Sender: L2capSender;

    fn control_rx(&self) -> &Self::Receiver;
    fn data_rx(&self) -> &Self::Receiver;
    fn control_tx(&self) -> &Self::Sender;
    fn data_tx(&self) -> &Self::Sender;

    /// Changes whenever BLE queues are drained for a connection transition.
    /// Boards without BLE can return a constant.
    fn session_generation(&self) -> u32;
}

pub trait L2capReceiver {
    fn receive(&self) -> impl Future<Output = HostMsg>;
}

pub trait L2capSender {
    fn send(&self, msg: UnitMsg) -> impl Future<Output = ()>;
    fn try_send(&self, msg: UnitMsg) -> Result<(), ()>;
}

/// Turns IMU samples into the reports a board sends.
pub trait ImuReporter: Default {
    /// Takes a sample taken at `timestamp` and returns a report when one is due.
    fn push(
        &mut self,
        timestamp: u32,
        accel: nalgebra::Vector3<f32>,
        gyro: nalgebra::Vector3<f32>,
        report_hz: u16,
    ) -> Option<odyssey_protocol::AccelReport>;
}

/// One report per sample, for sensors whose own filter sets the report rate.
#[derive(Default, Debug)]
pub struct EverySample(Option<u32>);

impl ImuReporter for EverySample {
    fn push(
        &mut self,
        timestamp: u32,
        accel: nalgebra::Vector3<f32>,
        gyro: nalgebra::Vector3<f32>,
        _report_hz: u16,
    ) -> Option<odyssey_protocol::AccelReport> {
        let duration_us = timestamp.wrapping_sub(self.0.replace(timestamp)?);
        Some(odyssey_protocol::AccelReport {
            timestamp,
            duration_us,
            accel,
            gyro,
        })
    }
}

/// The link a request arrived on, and so where its answers go.
#[derive(Clone, Copy, Debug)]
pub enum Link {
    /// USB bulk, in the connection numbered by `usb::generation`.
    Usb {
        /// Connection the request arrived in; an answer for an older one is dropped.
        generation: u32,
    },
    /// BLE L2CAP, in the session numbered by `L2capChannels::session_generation`.
    Ble {
        /// Session the request arrived in.
        session: u32,
    },
}

pub trait Platform {
    type Imu: Imu;
    type ImuInterrupt: ImuInterrupt;
    type ImuReporter: ImuReporter;
    type L2capChannels: L2capChannels;
    type Timer: embassy_nrf::timer::Instance;

    const NAME: &'static str;

    /// OTA service supplied by this board's library, absent on USB-only boards.
    const OTA: Option<ota_channel::OtaHandle>;

    /// IMU accelerometer scaling: LSB per g
    const ACC_LSB_PER_G: f32;

    /// IMU gyroscope scaling: LSB per degree/second
    const GYRO_LSB_PER_DPS: f32;

    /// Maps raw accel axes into the common frame.
    fn transform_accel(raw: [i32; 3]) -> [i32; 3];

    /// Maps raw gyro axes into the common frame.
    fn transform_gyro(raw: [i32; 3]) -> [i32; 3];

    /// Rounds an accelerometer ODR (Hz) to the nearest rate the sensor supports.
    fn round_accel_odr(hz: u16) -> u16;

    /// Device ID for this platform
    fn device_id() -> [u8; 8];

    /// Waits for this board's settings worker before resetting flash hardware.
    fn settings_wait_settled(timeout: embassy_time::Duration) -> impl Future<Output = ()>;

    /// Features this board implements, reported in `Hello`.
    const CAPABILITIES: Capabilities = Capabilities::BATTERY_STREAM
        .union(Capabilities::BOOTLOADER_VERSION)
        .union(Capabilities::FIRMWARE_IDENTITY);

    /// Hands a control request this crate does not serve (bonds, pairing) to the board's control
    /// task, which answers `request_id` on `link` itself. Returns `false` when the board has
    /// none, and the host is answered `Unsupported`.
    fn forward_control(_request_id: u16, _request: Request, _link: Link) -> bool {
        false
    }

    /// Sets pending ship-mode state before legacy ATS resets for power-off.
    fn set_pending_ship_flag() -> bool {
        false
    }

    /// Update the BLE advertising name. No-op on platforms without BLE.
    fn set_ble_name(_name: &str) {}

    /// Net-core version, empty when unknown or when the platform has no net core.
    fn netcore_version() -> FirmwareVersionString {
        FirmwareVersionString::default()
    }

    /// Stage2 bootloader version, empty when unknown or when the platform has no versioned
    /// bootloader.
    fn bootloader_version() -> FirmwareVersionString {
        FirmwareVersionString::default()
    }
}
