//! ICM-first IMU selection; LSM6DSV320X fallback on its independent SPI bus.

use atslite_common::icm_fifo::{self, Clkin, IcmFifo};
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pin, Port, Pull};
use embassy_nrf::peripherals::{SERIAL0, SERIAL1};
use embassy_nrf::spim::{self, Spim};
use embassy_nrf::{Peri, gpiote, ppi, timer};
use embassy_time::{Delay, Duration, with_timeout};
use embedded_hal_async::spi::SpiDevice;
use embedded_hal_bus::spi::ExclusiveDevice;
use icm426xx::{Device, Icm42688};

use crate::pins::{Icm42688p, Lsm6dsv320x};
use crate::sensors::{Imu, SensorInterrupt};
use crate::{Irqs, lsm};

const ICM_WHO_AM_I: u8 = 0x75;
const ICM_READ: u8 = 0x80;

/// The SPI bus of the ICM-42688-P.
pub type ImuSpi = ExclusiveDevice<Spim<'static, embassy_nrf::mode::Async>, Output<'static>, Delay>;

/// IMU startup failed before a usable motion stream was available.
#[derive(Debug, defmt::Format)]
pub enum InitError {
    Spi,
    Lsm(lsm::LsmError),
}

/// Selects ICM when its identity matches, otherwise initializes the LSM.
///
/// Unpopulated MISO lines are pulled down and inactive interrupt inputs are
/// disconnected. Startup is bounded; CLKIN is retained only for a ready ICM.
#[expect(
    clippy::too_many_arguments,
    reason = "Each peripheral parameter owns a distinct IMU resource"
)]
pub async fn init<T: timer::Instance, C: gpiote::Channel>(
    icm_instance: Peri<'static, SERIAL0>,
    lsm_instance: Peri<'static, SERIAL1>,
    icm_pins: Icm42688p,
    lsm_pins: Lsm6dsv320x,
    clkin_timer_instance: Peri<'static, T>,
    clkin_ppi_ch: Peri<'static, impl ppi::ConfigurableChannel>,
    clkin_gpiote_ch: Peri<'static, C>,
) -> Result<(Imu, SensorInterrupt), InitError> {
    let icm_int = Input::new_async(icm_pins.int1, Irqs, Pull::Up);
    let lsm_int = Input::new_async(lsm_pins.int1, Irqs, Pull::Up);
    let _lsm_int2 = Input::new(lsm_pins.int2, Pull::Down);
    let mut config = spim::Config::default();
    config.frequency = spim::Frequency::M8;
    config.mode = spim::MODE_3;
    config.bit_order = spim::BitOrder::MsbFirst;
    let miso_pins = [
        (icm_pins.miso.port(), icm_pins.miso.pin()),
        (lsm_pins.miso.port(), lsm_pins.miso.pin()),
    ];
    let icm_spim = Spim::new(
        icm_instance,
        icm_pins.sck,
        icm_pins.mosi,
        icm_pins.miso,
        Irqs,
        config.clone(),
    );
    // The LSM adapter only makes blocking transfers. An async-mode Spim serves them too and
    // shares its code with the ICM bus. A blocking-mode Spim costs 640 B of flash that the
    // image does not have to spare.
    let lsm_spim = Spim::new(
        lsm_instance,
        lsm_pins.sck,
        lsm_pins.mosi,
        lsm_pins.miso,
        Irqs,
        config,
    );
    // SPIM clears GPIO pulls; hold unpopulated MISO lines at a known level.
    for (port, pin) in miso_pins {
        let gpio = match port {
            Port::Port0 => embassy_nrf::pac::P0,
            Port::Port1 => embassy_nrf::pac::P1,
        };
        gpio.pin_cnf(usize::from(pin)).modify(|w| {
            w.set_pull(embassy_nrf::pac::gpio::vals::Pull::Pulldown);
        });
    }
    let Ok(mut icm_spi) = ExclusiveDevice::new(
        icm_spim,
        Output::new(icm_pins.cs, Level::High, OutputDrive::Standard),
        Delay,
    );
    let Ok(mut lsm_spi) = ExclusiveDevice::new(
        lsm_spim,
        Output::new(lsm_pins.cs, Level::High, OutputDrive::Standard),
        Delay,
    );

    let mut identity = [ICM_WHO_AM_I | ICM_READ, 0];
    icm_spi
        .transfer_in_place(&mut identity)
        .await
        .map_err(|_| InitError::Spi)?;
    if Icm42688::WHO_AM_I.contains(&identity[1]) {
        let clkin = Clkin::start(
            icm_pins.clkin,
            clkin_timer_instance,
            clkin_ppi_ch,
            clkin_gpiote_ch,
        );
        let started = with_timeout(Duration::from_millis(250), icm_fifo::start(icm_spi)).await;
        if let Ok(Ok(driver)) = started {
            match lsm::Lsm6dsv320xSensor::standby(&mut lsm_spi) {
                Ok(()) | Err(lsm::LsmError::WrongWhoAmI) => {}
                Err(error) => return Err(InitError::Lsm(error)),
            }
            clkin.persist();
            defmt::info!("ICM42688 selected (WHO_AM_I {=u8:#x})", driver.who_am_i());
            return Ok((
                Imu::Icm(IcmFifo::new(driver)),
                SensorInterrupt { int1: icm_int },
            ));
        }
        defmt::warn!("ICM initialization failed; trying LSM");
    }

    let sensor = lsm::Lsm6dsv320xSensor::initialize(lsm_spi)
        .await
        .map_err(InitError::Lsm)?;
    defmt::info!("LSM6DSV320X selected");
    Ok((Imu::Lsm(sensor), SensorInterrupt { int1: lsm_int }))
}
