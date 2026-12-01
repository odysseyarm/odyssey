use core::convert::Infallible;

use bmi2::bmi2_async::Bmi2;
use bmi2::config;
use bmi2::interface::SpiInterface;
use bmi2::types::{Burst, Error, IntIoCtrl, IntLatch, IntMapData, MapData, PwrCtrl};
use embassy_nrf::Peri;
use embassy_nrf::gpio::{self, Input, Output, Pin, Pull};
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::mode::Async;
use embassy_nrf::spim::{self, Spim};
use embassy_time::Delay;
use embedded_hal_bus::spi::DeviceError;

type Bmi2Type<const N: usize> = Bmi2<
    SpiInterface<
        embedded_hal_bus::spi::ExclusiveDevice<Spim<'static, Async>, Output<'static>, Delay>,
    >,
    Delay,
    N,
>;

/// Since: Odyssey Desktop 0.7.0.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct VmImu<const N: usize> {
    inner: Bmi2Type<N>,
    // BMI270 timestamp tracking state
    last_ts_raw: Option<u32>,
    ts_micros: u32,
}

/// Since: Odyssey Desktop 0.7.0.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct VmImuInterrupt {
    irq: Input<'static, Async>,
}

impl<const N: usize> legacy_common::platform::Imu for VmImu<N> {
    type Error = Error<DeviceError<spim::Error, Infallible>>;
    type Interrupt = VmImuInterrupt;

    fn read_data(
        &mut self,
    ) -> impl Future<Output = Result<legacy_common::platform::ImuData, Self::Error>> {
        async move {
            const TS_BITS: u32 = 24;
            const TS_MASK: u32 = (1 << TS_BITS) - 1; // 0x00FF_FFFF
            const TICK_US_NUM: u32 = 625;
            const TICK_US_DEN_SHIFT: u32 = 4;

            let pkt = self.inner.get_data().await?;

            let ts_raw = pkt.time & TS_MASK;
            let dt_ticks_u32 = match self.last_ts_raw {
                Some(prev) => (ts_raw.wrapping_sub(prev)) & TS_MASK,
                None => 0,
            };
            self.last_ts_raw = Some(ts_raw);

            // BMI270 ticks are 39.0625 µs: µs = ticks * 625 / 16, multiplied in u64.
            let dt_us =
                (((dt_ticks_u32 as u64) * (TICK_US_NUM as u64)) >> TICK_US_DEN_SHIFT) as u32;
            self.ts_micros = self.ts_micros.wrapping_add(dt_us);

            Ok(legacy_common::platform::ImuData {
                accel: [pkt.acc.x as i32, pkt.acc.y as i32, pkt.acc.z as i32],
                gyro: [pkt.gyr.x as i32, pkt.gyr.y as i32, pkt.gyr.z as i32],
                timestamp_micros: self.ts_micros,
            })
        }
    }
}

impl legacy_common::platform::ImuInterrupt for VmImuInterrupt {
    fn wait(&mut self) -> impl Future<Output = ()> {
        self.irq.wait_for_low()
    }
}

// Kept as a by-value const array (not a `&'static` slice) because `bmi2::types::Odr`
// is neither `Copy` nor `Clone`, so entries can only be read out of a fresh const value.
const VALID_ODRS_BMI270: [(u16, bmi2::types::Odr); 15] = {
    use bmi2::types::Odr;
    [
        (1, Odr::Odr0p78),
        (2, Odr::Odr1p5),
        (3, Odr::Odr3p1),
        (6, Odr::Odr6p25),
        (13, Odr::Odr12p5),
        (25, Odr::Odr25),
        (50, Odr::Odr50),
        (100, Odr::Odr100),
        (200, Odr::Odr200),
        (400, Odr::Odr400),
        (800, Odr::Odr800),
        (1600, Odr::Odr1k6),
        (3200, Odr::Odr3k2),
        (6400, Odr::Odr6k4),
        (12800, Odr::Odr12k8),
    ]
};

fn nearest_odr_index(hz: u16) -> usize {
    let mut best = 0;
    for (i, &(val, _)) in VALID_ODRS_BMI270.iter().enumerate() {
        let curr_diff = (hz as i32 - VALID_ODRS_BMI270[best].0 as i32).unsigned_abs();
        let new_diff = (hz as i32 - val as i32).unsigned_abs();
        if new_diff < curr_diff {
            best = i;
        }
    }
    best
}

fn round_odr_bmi270(hz: u16) -> bmi2::types::Odr {
    let idx = nearest_odr_index(hz);
    VALID_ODRS_BMI270.into_iter().nth(idx).unwrap().1
}

/// Since: Odyssey Desktop 0.7.0.
pub fn round_accel_odr_hz(hz: u16) -> u16 {
    VALID_ODRS_BMI270[nearest_odr_index(hz)].0
}

/// Since: Odyssey Desktop 0.7.0.
pub async fn init<SPI, IRQ, SCK, MOSI, MISO, CS, IrqPin, const N: usize, const MAX: u16>(
    spi: Peri<'static, SPI>,
    irqs: IRQ,
    sck: Peri<'static, SCK>,
    mosi: Peri<'static, MOSI>,
    miso: Peri<'static, MISO>,
    cs: Peri<'static, CS>,
    irq: Peri<'static, IrqPin>,
    accel_odr: u16,
) -> Result<(VmImu<N>, VmImuInterrupt), Error<DeviceError<spim::Error, Infallible>>>
where
    SPI: spim::Instance,
    IRQ: Binding<<SPI as spim::Instance>::Interrupt, spim::InterruptHandler<SPI>>
        + Binding<
            <IrqPin as embassy_nrf::gpiote::GpiotePin>::Interrupt,
            gpio::InterruptHandler<IrqPin>,
        > + Copy
        + 'static,
    SCK: spim::SckPin<SPI>,
    MOSI: spim::MosiPin<SPI>,
    MISO: spim::MisoPin<SPI>,
    CS: Pin,
    IrqPin: embassy_nrf::gpiote::GpiotePin,
{
    let irq = Input::new_async(irq, irqs, Pull::None);

    let mut spim_config = spim::Config::default();
    spim_config.frequency = spim::Frequency::M8;
    spim_config.mode = spim::MODE_0;
    spim_config.bit_order = spim::BitOrder::MsbFirst;

    let spi_device =
        legacy_common::utils::make_spi_dev(spi, irqs, sck, mosi, miso, cs, spim_config);

    let mut imu: Bmi2Type<N> = Bmi2::new_spi(spi_device, Delay, Burst::new(MAX)).await;

    let chip_id = imu.get_chip_id().await.unwrap();
    defmt::info!("BMI270 chip id: {}", chip_id);

    imu.init(&config::BMI270_CONFIG_FILE).await?;
    let acc_conf = {
        use bmi2::types::{AccBwp, AccConf, PerfMode};
        AccConf {
            odr: round_odr_bmi270(accel_odr),
            bwp: AccBwp::Osr4Avg1,
            filter_perf: PerfMode::Perf,
        }
    };
    let gyr_conf = {
        use bmi2::types::{GyrBwp, GyrConf, Odr, PerfMode};
        GyrConf {
            odr: Odr::Odr100,
            bwp: GyrBwp::Osr4,
            filter_perf: PerfMode::Perf,
            noise_perf: PerfMode::Perf,
        }
    };
    imu.disable_power_save().await?;
    imu.set_acc_conf(acc_conf).await?;
    imu.set_gyr_conf(gyr_conf).await?;
    imu.set_acc_range(bmi2::types::AccRange::Range16g).await?;
    imu.set_gyr_range(bmi2::types::GyrRange {
        range: bmi2::types::GyrRangeVal::Range500,
        ois_range: bmi2::types::OisRange::Range250,
    })
    .await?;
    imu.set_int_map_data(IntMapData {
        int1: MapData {
            ffull: false,
            fwm: false,
            drdy: true,
            err: false,
        },
        int2: MapData {
            ffull: false,
            fwm: false,
            drdy: false,
            err: false,
        },
    })
    .await?;
    imu.set_int1_io_ctrl(IntIoCtrl {
        level: bmi2::types::OutputLevel::ActiveLow,
        od: bmi2::types::OutputBehavior::PushPull,
        output_en: true,
        input_en: false,
    })
    .await?;
    imu.set_pwr_ctrl(PwrCtrl {
        acc_en: true,
        gyr_en: true,
        aux_en: false,
        temp_en: false,
    })
    .await?;
    imu.set_int_latch(IntLatch::None).await?;

    Ok((
        VmImu {
            inner: imu,
            last_ts_raw: None,
            ts_micros: 0,
        },
        VmImuInterrupt { irq },
    ))
}
