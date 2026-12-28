//! The ICM-42688-P on SPIM4, read by `atslite_common::icm_fifo`.

use atslite_common::icm_fifo::{self, Clkin, IcmError, IcmFifo};
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pin, Pull};
use embassy_nrf::mode::Async;
use embassy_nrf::peripherals::{P0_21, SPIM4};
use embassy_nrf::{Peri, gpiote, interrupt, ppi, spim, timer};
use embassy_time::{Delay, Duration, with_timeout};
use embedded_hal_bus::spi::ExclusiveDevice;

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct AtsliteImu {
    fifo: IcmFifo<ExclusiveDevice<spim::Spim<'static, Async>, Output<'static>, Delay>>,
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct AtsliteImuInterrupt {
    int1: Input<'static, Async>,
}

impl legacy_common::platform::Imu for AtsliteImu {
    type Error = IcmError;

    async fn read_data(&mut self) -> Result<legacy_common::platform::ImuData, Self::Error> {
        // legacy-common maps the axes and scales through the Platform trait.
        let sample = self.fifo.next().await?;
        Ok(legacy_common::platform::ImuData {
            accel: sample.accel,
            gyro: sample.gyro,
            timestamp_micros: sample.timestamp_micros,
        })
    }

    fn has_pending_data(&self) -> bool {
        self.fifo.has_pending()
    }
}

impl legacy_common::platform::ImuInterrupt for AtsliteImuInterrupt {
    fn wait(&mut self) -> impl Future<Output = ()> {
        self.int1.wait_for_low()
    }
}

const START_TIMEOUT: Duration = Duration::from_millis(250);

/// Starts the IMU. Returns `None` when it doesn't answer or takes too long.
#[allow(clippy::too_many_arguments)]
pub async fn init<T: timer::Instance, C: gpiote::Channel>(
    spim_instance: Peri<'static, SPIM4>,
    cs: Peri<'static, impl Pin>,
    sck: Peri<'static, impl spim::SckPin<SPIM4>>,
    miso: Peri<'static, impl spim::MisoPin<SPIM4>>,
    mosi: Peri<'static, impl spim::MosiPin<SPIM4>>,
    int1: Peri<'static, P0_21>,
    clkin: Peri<'static, impl gpiote::GpiotePin>,
    clkin_timer_instance: Peri<'static, T>,
    clkin_ppi_ch: Peri<'static, impl ppi::ConfigurableChannel>,
    clkin_gpiote_ch: Peri<'static, C>,
) -> Option<(AtsliteImu, AtsliteImuInterrupt)>
where
    crate::Irqs: interrupt::typelevel::Binding<
            <SPIM4 as spim::Instance>::Interrupt,
            spim::InterruptHandler<SPIM4>,
        >,
{
    let int1 = Input::new_async(int1, crate::Irqs, Pull::None);
    let cs = Output::new(cs, Level::High, OutputDrive::Standard);
    Clkin::start(clkin, clkin_timer_instance, clkin_ppi_ch, clkin_gpiote_ch).persist();

    let mut spim_config = spim::Config::default();
    spim_config.frequency = spim::Frequency::M8;
    spim_config.mode = spim::MODE_3;
    spim_config.bit_order = spim::BitOrder::MsbFirst;
    let spim = spim::Spim::new(spim_instance, sck, mosi, miso, crate::Irqs, spim_config);

    let Ok(spi_device) = ExclusiveDevice::new(spim, cs, Delay);
    let driver = match with_timeout(START_TIMEOUT, icm_fifo::start(spi_device)).await {
        Ok(Ok(driver)) => driver,
        Ok(Err(error)) => {
            defmt::error!("ICM42688 failed: {:?}", defmt::Debug2Format(&error));
            return None;
        }
        Err(_) => {
            defmt::error!("ICM42688 did not start in time");
            return None;
        }
    };
    defmt::info!(
        "ICM42688 initialized (WHO_AM_I {=u8:#x})",
        driver.who_am_i()
    );

    Some((
        AtsliteImu {
            fifo: IcmFifo::new(driver),
        },
        AtsliteImuInterrupt { int1 },
    ))
}
