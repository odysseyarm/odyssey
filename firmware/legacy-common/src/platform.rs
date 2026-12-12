//! Traits each board crate (legacy-vm, legacy-atslite) implements so the core
//! logic here stays board-independent.
use crate::odyssey_protocol::FirmwareVersionString;
use crate::odyssey_protocol::v1::{Capabilities, HostMsg, Request, UnitMsg};

/// One IMU sample.
///
/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug)]
pub struct ImuData {
    /// Since: Odyssey Desktop 0.7.0.
    pub accel: [i32; 3],
    /// Since: Odyssey Desktop 0.7.0.
    pub gyro: [i32; 3],
    /// Since: Odyssey Desktop 0.7.0.
    pub timestamp_micros: u32,
}

/// Since: Odyssey Desktop 0.7.0.
pub trait Imu {
    /// Since: Odyssey Desktop 0.7.0.
    type Error: core::fmt::Debug;
    /// Since: Odyssey Desktop 0.7.0.
    type Interrupt;

    /// Reads accel, gyro and a timestamp. The timestamp is in microseconds and
    /// may wrap, so compare it with wrapping arithmetic.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn read_data(&mut self) -> impl Future<Output = Result<ImuData, Self::Error>>;

    /// Whether another captured sample can be read without waiting for an interrupt.
    fn has_pending_data(&self) -> bool {
        false
    }
}

/// Since: Odyssey Desktop 0.7.0.
pub trait ImuInterrupt {
    /// Since: Odyssey Desktop 0.7.0.
    fn wait(&mut self) -> impl Future<Output = ()>;
}

/// BLE L2CAP channels. Boards without BLE (the VM) supply a mock that never
/// receives and drops what it sends.
///
/// Since: Odyssey Desktop 0.7.0.
pub trait L2capChannels: Sized {
    /// Since: Odyssey Desktop 0.7.0.
    type Receiver: L2capReceiver;
    /// Since: Odyssey Desktop 0.7.0.
    type Sender: L2capSender;

    /// Since: Odyssey Desktop 0.7.0.
    fn control_rx(&self) -> &Self::Receiver;
    /// Since: Odyssey Desktop 0.7.0.
    fn data_rx(&self) -> &Self::Receiver;
    /// Since: Odyssey Desktop 0.7.0.
    fn control_tx(&self) -> &Self::Sender;
    /// Since: Odyssey Desktop 0.7.0.
    fn data_tx(&self) -> &Self::Sender;

    /// Changes whenever BLE queues are drained for a connection transition.
    /// Boards without BLE can return a constant.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn session_generation(&self) -> u32;
}

/// Since: Odyssey Desktop 0.7.0.
pub trait L2capReceiver {
    /// Since: Odyssey Desktop 0.7.0.
    fn receive(&self) -> impl Future<Output = HostMsg>;
}

/// Since: Odyssey Desktop 0.7.0.
pub trait L2capSender {
    /// Since: Odyssey Desktop 0.7.0.
    fn send(&self, msg: UnitMsg) -> impl Future<Output = ()>;
    /// Since: Odyssey Desktop 0.7.0.
    fn try_send(&self, msg: UnitMsg) -> Result<(), ()>;
}

/// Turns IMU samples into the reports a board sends.
///
/// Since: Unreleased.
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
///
/// Since: Unreleased.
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
///
/// Since: Unreleased.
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

/// Since: Odyssey Desktop 0.7.0.
pub trait Platform {
    /// Since: Odyssey Desktop 0.7.0.
    type Imu: Imu;
    /// Since: Odyssey Desktop 0.7.0.
    type ImuInterrupt: ImuInterrupt;
    /// Since: Unreleased.
    type ImuReporter: ImuReporter;
    /// Since: Odyssey Desktop 0.7.0.
    type L2capChannels: L2capChannels;
    /// Since: Odyssey Desktop 0.7.0.
    type Timer: embassy_nrf::timer::Instance;

    /// Since: Odyssey Desktop 0.7.0.
    const NAME: &'static str;

    /// OTA service supplied by this board's library, absent on USB-only boards.
    const OTA: Option<ota_channel::OtaHandle>;

    /// IMU accelerometer scaling: LSB per g
    ///
    /// Since: Odyssey Desktop 0.7.0.
    const ACC_LSB_PER_G: f32;

    /// IMU gyroscope scaling: LSB per degree/second
    ///
    /// Since: Odyssey Desktop 0.7.0.
    const GYRO_LSB_PER_DPS: f32;

    /// Maps raw accel axes into the common frame.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn transform_accel(raw: [i32; 3]) -> [i32; 3];

    /// Maps raw gyro axes into the common frame.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn transform_gyro(raw: [i32; 3]) -> [i32; 3];

    /// Rounds an accelerometer ODR (Hz) to the nearest rate the sensor supports.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn round_accel_odr(hz: u16) -> u16;

    /// Device ID for this platform
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn device_id() -> [u8; 8];

    /// Waits for this board's settings worker before resetting flash hardware.
    fn settings_wait_settled(timeout: embassy_time::Duration) -> impl Future<Output = ()>;

    /// Features this board implements, reported in `Hello`.
    ///
    /// Since: Unreleased.
    const CAPABILITIES: Capabilities = Capabilities::BATTERY_STREAM
        .union(Capabilities::BOOTLOADER_VERSION)
        .union(Capabilities::FIRMWARE_IDENTITY);

    /// Hands a control request this crate does not serve (bonds, pairing) to the board's control
    /// task, which answers `request_id` on `link` itself. Returns `false` when the board has
    /// none, and the host is answered `Unsupported`.
    ///
    /// Since: Unreleased.
    fn forward_control(_request_id: u16, _request: Request, _link: Link) -> bool {
        false
    }

    /// Sets pending ship-mode state before legacy ATS resets for power-off.
    fn set_pending_ship_flag() -> bool {
        false
    }

    /// Update the BLE advertising name. No-op on platforms without BLE.
    ///
    /// Since: Odyssey Desktop 0.7.0.
    fn set_ble_name(_name: &str) {}

    /// Net-core version, empty when unknown or when the platform has no net core.
    ///
    /// Since: Unreleased.
    fn netcore_version() -> FirmwareVersionString {
        FirmwareVersionString::default()
    }

    /// Stage2 bootloader version, empty when unknown or when the platform has no versioned
    /// bootloader.
    ///
    /// Since: Unreleased.
    fn bootloader_version() -> FirmwareVersionString {
        FirmwareVersionString::default()
    }
}
