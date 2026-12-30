//! The legacy ATSlite as a legacy-common `Platform`: capabilities, IMU scales and axis
//! transforms, and the hooks into atslite-common for settings, versions and device control.

use atslite_common::device_control::Origin;
use atslite_common::icm_fifo;
use legacy_common::odyssey_protocol::v1::{Capabilities, Request};
use legacy_common::odyssey_protocol::{FirmwareVersion, ProductId};
use legacy_common::platform::Link;
use legacy_common::settings::SettingsStore;

use crate::imu::{AtsliteImu, AtsliteImuInterrupt};
use crate::l2cap::AtsliteL2capChannels;

#[derive(Debug)]
pub struct AtslitePlatform;

impl legacy_common::platform::Platform for AtslitePlatform {
    type Imu = Option<AtsliteImu>;
    type ImuInterrupt = Option<AtsliteImuInterrupt>;
    type L2capChannels = AtsliteL2capChannels;
    type Timer = embassy_nrf::peripherals::TIMER0;

    const NAME: &'static str = "ATSlite (nRF5340)";
    const PRODUCT: ProductId = ProductId::AtsLite;
    const CAPABILITIES: Capabilities = Capabilities::BATTERY_STREAM
        .union(Capabilities::NETCORE_VERSION)
        .union(Capabilities::BOOTLOADER_VERSION)
        .union(Capabilities::BOND_MANAGEMENT)
        .union(Capabilities::DERIVED_BLE_ADDRESS)
        .union(Capabilities::OTA)
        .union(Capabilities::DEVICE_CONTROL)
        .union(Capabilities::FIRMWARE_IDENTITY);
    const OTA: Option<ota_channel::OtaHandle> = Some(ota_channel::OtaHandle);

    const ACC_LSB_PER_G: f32 = icm_fifo::ACCEL_LSB_PER_G;
    const GYRO_LSB_PER_DPS: f32 = icm_fifo::GYRO_LSB_PER_DPS;

    // ICM42688 mounting: keep X, flip Y and Z.
    fn transform_accel(raw: [i32; 3]) -> [i32; 3] {
        [raw[0], -raw[1], -raw[2]]
    }

    fn transform_gyro(raw: [i32; 3]) -> [i32; 3] {
        [raw[0], -raw[1], -raw[2]]
    }

    fn device_id() -> [u8; 8] {
        crate::utils::device_id()
    }

    fn settings_store() -> &'static SettingsStore {
        &atslite_common::settings::STORE
    }

    fn set_ble_name(name: &str) {
        atslite_common::ble::peripheral::set_device_name_initial(name);
    }

    fn netcore_version() -> FirmwareVersion {
        crate::ble::netcore::netcore_version()
    }

    fn forward_control(request_id: u16, request: Request, link: Link) -> bool {
        let origin = match link {
            Link::Usb { generation } => Origin::UsbBulk { generation },
            Link::Ble { session } => Origin::Ble {
                session: Some(session),
            },
        };
        atslite_common::device_control::try_send_forwarded(request_id, request, origin)
    }

    fn measured_turning(rate: f32) {
        atslite_common::power_state::measured_turning(rate);
    }

    fn set_pending_ship_flag() -> bool {
        atslite_common::power::set_pending_ship_flag();
        true
    }

    fn bootloader_version() -> FirmwareVersion {
        atslite_common::bootloader_version::bootloader_version()
    }
}
