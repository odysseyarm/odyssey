//! Traits each board crate (legacy-vm, legacy-atslite) implements so the core
//! logic here stays board-independent.
pub use odyssey_protocol::v1::Link;

use crate::odyssey_protocol::v1::{Capabilities, HostMsg, Request, UnitMsg};
use crate::odyssey_protocol::{FirmwareVersion, ProductId};
use crate::settings::SettingsStore;

/// One IMU sample.
#[derive(Debug)]
pub struct ImuData {
    pub accel: [i32; 3],
    pub gyro: [i32; 3],
    pub timestamp_micros: u32,
}

pub trait Imu {
    type Error: defmt::Format;

    /// Reads accel, gyro and a timestamp. The timestamp is in microseconds and
    /// may wrap, so compare it with wrapping arithmetic.
    fn read_data(&mut self) -> impl Future<Output = Result<ImuData, Self::Error>>;

    /// Whether another captured sample can be read without waiting for an interrupt.
    fn has_pending_data(&self) -> bool {
        false
    }

    /// How much later motion shows in the samples than their timestamps say, in microseconds.
    fn latency_us(&self) -> u32 {
        0
    }
}

pub trait ImuInterrupt {
    fn wait(&mut self) -> impl Future<Output = ()>;
}

/// `None` stands for an IMU that did not start. It never yields a sample, so object mode serves
/// the host and the cameras without motion reports.
impl<I: Imu> Imu for Option<I> {
    type Error = I::Error;

    async fn read_data(&mut self) -> Result<ImuData, Self::Error> {
        match self {
            Some(imu) => imu.read_data().await,
            None => core::future::pending().await,
        }
    }

    fn has_pending_data(&self) -> bool {
        self.as_ref().is_some_and(Imu::has_pending_data)
    }

    fn latency_us(&self) -> u32 {
        self.as_ref().map_or(0, Imu::latency_us)
    }
}

impl<I: ImuInterrupt> ImuInterrupt for Option<I> {
    async fn wait(&mut self) {
        match self {
            Some(interrupt) => interrupt.wait().await,
            None => core::future::pending().await,
        }
    }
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

pub trait Platform {
    type Imu: Imu;
    type ImuInterrupt: ImuInterrupt;
    type L2capChannels: L2capChannels;
    type Timer: embassy_nrf::timer::Instance;

    const NAME: &'static str;

    /// Tells hosts which tracker this is, in the USB descriptors and in answers.
    const PRODUCT: ProductId;

    /// OTA service supplied by this board's library, absent on USB-only boards.
    const OTA: Option<ota_channel::OtaHandle>;

    /// IMU accelerometer scale in LSB per g.
    const ACC_LSB_PER_G: f32;

    /// IMU gyroscope scale in LSB per degree per second.
    const GYRO_LSB_PER_DPS: f32;

    /// Maps raw accel axes into the common frame.
    fn transform_accel(raw: [i32; 3]) -> [i32; 3];

    /// Maps raw gyro axes into the common frame.
    fn transform_gyro(raw: [i32; 3]) -> [i32; 3];

    /// Returns the device ID of this board.
    fn device_id() -> [u8; 8];

    /// Returns the store whose worker writes this board's settings.
    fn settings_store() -> &'static SettingsStore;

    /// Features this board implements, reported in `Hello`.
    const CAPABILITIES: Capabilities = Capabilities::BATTERY_STREAM
        .union(Capabilities::BOOTLOADER_VERSION)
        .union(Capabilities::FIRMWARE_IDENTITY);

    /// Hands a request about bonds or pairing to the board's control task, which answers
    /// `request_id` on `link` itself. Returns `false` when its queue is full, and the host is
    /// answered `Busy`. Only called with [`Capabilities::BOND_MANAGEMENT`].
    fn forward_control(_request_id: u16, _request: Request, _link: Link) -> bool {
        false
    }

    /// Takes in how fast the tracker turns, in radians a second. A board that can turn itself off
    /// finds out from this whether somebody uses it.
    fn measured_turning(_rate: f32) {}

    /// Sets pending ship-mode state before legacy ATS resets for power-off.
    fn set_pending_ship_flag() -> bool {
        false
    }

    /// Updates the BLE advertising name. Has no default, so a board with BLE can't miss it.
    fn set_ble_name(name: &str);

    /// Returns the net-core version, unknown when the platform has no readable version.
    fn netcore_version() -> FirmwareVersion {
        FirmwareVersion::Unknown
    }

    /// Returns the stage2 bootloader version, unknown when the platform has no readable version.
    fn bootloader_version() -> FirmwareVersion {
        FirmwareVersion::Unknown
    }
}
