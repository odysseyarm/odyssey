//! Board support for lite1: the PAG7665QN vision sensor and nPM1300 PMIC.

#![no_std]

pub mod battery_model;
pub mod imu;
pub mod init;
pub mod lsm;
pub mod pins;
pub mod sensors;
pub mod usb;

pub use atslite_common::{
    ble, device_control, device_control_task, nrf5340_init, object_mode, pmic_leds, power,
    power_button, power_state, settings, utils,
};
pub use embassy_executor;
pub use embassy_nrf;
use embassy_nrf::{bind_interrupts, gpio, peripherals, spim, twim};

bind_interrupts!(pub struct Irqs {
    SERIAL0 => spim::InterruptHandler<peripherals::SERIAL0>;
    SERIAL1 => spim::InterruptHandler<peripherals::SERIAL1>;
    SPIM4 => spim::InterruptHandler<peripherals::SPIM4>;
    SERIAL2 => twim::InterruptHandler<peripherals::SERIAL2>;
    USBD => embassy_nrf::usb::InterruptHandler<peripherals::USBD>;
    USBREGULATOR => embassy_nrf::usb::vbus_detect::InterruptHandler;
    IPC => embassy_nrf::ipc::InterruptHandler<peripherals::IPC>;
    GPIOTE0 => gpio::InterruptHandler<peripherals::P0_21>,
        gpio::InterruptHandler<peripherals::P1_00>,
        gpio::InterruptHandler<peripherals::P1_15>,
        gpio::InterruptHandler<peripherals::P0_05>,
        gpio::InterruptHandler<peripherals::P0_04>;
});

/// Expands to a zeroed `&'static mut [u8; $size]` buffer. Each expansion site can take it once.
#[macro_export]
macro_rules! static_byte_buffer {
    ($size:expr) => {{
        static BUFFER: static_cell::ConstStaticCell<[u8; $size]> =
            static_cell::ConstStaticCell::new([0u8; $size]);
        BUFFER.take()
    }};
}
