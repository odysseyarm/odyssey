//! BMI270 IMU of the VM on SPI. It takes 800 samples a second, and its FIFO keeps them until the
//! firmware reads them.

use core::convert::Infallible;

use bmi2::bmi2_async::Bmi2;
use bmi2::config;
use bmi2::types::{
    AccBwp, AccConf, AccRange, Burst, Error, FifoConf, FifoTagIntEnable, GyrBwp, GyrConf, GyrRange,
    GyrRangeVal, IntIoCtrl, IntLatch, IntMapData, MapData, Odr, OisRange, OutputBehavior,
    OutputLevel, PerfMode, PwrCtrl,
};
use embassy_nrf::Peri;
use embassy_nrf::gpio::{self, Input, Output, Pin, Pull};
use embassy_nrf::interrupt::typelevel::Binding;
use embassy_nrf::mode::Async;
use embassy_nrf::spim::{self, Spim};
use embassy_time::{Delay, Duration, Timer};
use embedded_hal_async::spi::{Operation, SpiDevice as _};
use embedded_hal_bus::spi::{DeviceError, ExclusiveDevice};

mod fifo;

/// The time between two samples at 800 Hz, the rate closest to the ATS Lite's 1000 Hz.
const PERIOD_US: u32 = 1_250;

/// How much later a rotation shows in the samples than it would in plain means over each
/// sample's time. The gyro's filter takes 2.34 ms at 800 Hz (datasheet, table 13). A mean lags by
/// half a sample, 0.63 ms.
const LATENCY_US: u32 = 1_700;

/// How long the sensors take to start, 45 ms for the gyro, and their filters to settle.
const START_UP: Duration = Duration::from_millis(60);

const BUFFERED_SAMPLES: usize = 8;

// Registers.
const FIFO_LENGTH_0: u8 = 0x24;
const FIFO_DATA: u8 = 0x26;
const FEAT_PAGE: u8 = 0x2f;
/// On feature page 0.
const GYR_CAS: u8 = 0x3c;

type SpiDevice = ExclusiveDevice<Spim<'static, Async>, Output<'static>, Delay>;
type SpiError = DeviceError<spim::Error, Infallible>;

#[derive(Debug, defmt::Format)]
pub enum ReadError {
    Spi(#[defmt(Debug2Format)] SpiError),
    /// The FIFO holds no whole sample.
    NoSample,
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct VmImu {
    spi: SpiDevice,
    buffer: [u8; BUFFERED_SAMPLES * fifo::SAMPLE_FRAME],
    /// The part of `buffer` that is still to be used.
    unread: core::ops::Range<usize>,
    next: Option<fifo::Sample>,
    ts_micros: u32,
    /// How much of the Z rate shows in the X rate, in 1/512. Bosch measured it for this chip.
    cross_axis: i8,
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct VmImuInterrupt {
    irq: Input<'static, Async>,
}

impl VmImu {
    async fn read_registers(&mut self, first: u8, len: usize) -> Result<(), SpiError> {
        // The sensor sends one dummy byte before the data.
        self.spi
            .transaction(&mut [
                Operation::Write(&[first | 0x80]),
                Operation::Read(&mut [0]),
                Operation::Read(&mut self.buffer[..len]),
            ])
            .await
    }

    async fn read_cross_axis(&mut self) -> Result<(), SpiError> {
        self.spi.write(&[FEAT_PAGE, 0]).await?;
        self.read_registers(GYR_CAS, 2).await?;
        self.cross_axis = fifo::cross_axis(self.buffer[0]);
        Ok(())
    }

    /// Reads what the FIFO holds, as far as the buffer goes. The rest stays in the FIFO.
    async fn read_fifo(&mut self) -> Result<(), SpiError> {
        self.unread = 0..0;
        self.read_registers(FIFO_LENGTH_0, 2).await?;
        let held = u16::from_le_bytes([self.buffer[0], self.buffer[1] & 0x3f]);
        let len = usize::from(held).min(self.buffer.len());
        if len != 0 {
            self.read_registers(FIFO_DATA, len).await?;
        }
        self.unread = 0..len;
        Ok(())
    }

    fn take_buffered(&mut self) -> Option<fifo::Sample> {
        let mut bytes = &self.buffer[self.unread.clone()];
        let sample = fifo::next_sample(&mut bytes);
        self.unread.start = self.unread.end - bytes.len();
        sample
    }
}

impl legacy_common::platform::Imu for VmImu {
    type Error = ReadError;
    type Interrupt = VmImuInterrupt;

    async fn read_data(&mut self) -> Result<legacy_common::platform::ImuData, Self::Error> {
        if self.next.is_none() {
            self.read_fifo().await.map_err(ReadError::Spi)?;
            self.next = self.take_buffered();
        }
        if self.next.is_none() {
            // The pin had not gone back up yet after the last read. A sample comes within a period.
            Timer::after_micros(PERIOD_US.into()).await;
            self.read_fifo().await.map_err(ReadError::Spi)?;
            self.next = self.take_buffered();
        }
        let sample = self.next.take().ok_or(ReadError::NoSample)?;
        self.next = self.take_buffered();
        self.ts_micros = self.ts_micros.wrapping_add(sample.periods * PERIOD_US);
        Ok(legacy_common::platform::ImuData {
            accel: sample.accel.map(i32::from),
            gyro: sample.corrected_gyro(self.cross_axis),
            timestamp_micros: self.ts_micros,
        })
    }

    fn has_pending_data(&self) -> bool {
        self.next.is_some()
    }

    fn latency_us(&self) -> u32 {
        LATENCY_US
    }
}

impl legacy_common::platform::ImuInterrupt for VmImuInterrupt {
    /// The pin stays low while the FIFO holds a whole sample.
    fn wait(&mut self) -> impl Future<Output = ()> {
        self.irq.wait_for_low()
    }
}

pub async fn init<SPI, IRQ, SCK, MOSI, MISO, CS, IrqPin>(
    spi: Peri<'static, SPI>,
    irqs: IRQ,
    sck: Peri<'static, SCK>,
    mosi: Peri<'static, MOSI>,
    miso: Peri<'static, MISO>,
    cs: Peri<'static, CS>,
    irq: Peri<'static, IrqPin>,
) -> Result<(VmImu, VmImuInterrupt), Error<SpiError>>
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
    /// The driver writes its configuration file in bursts of this size, from a buffer of
    /// `BUFFER` bytes.
    const BURST: u16 = 256;
    const BUFFER: usize = 2048;

    let irq = Input::new_async(irq, irqs, Pull::None);

    let mut spim_config = spim::Config::default();
    spim_config.frequency = spim::Frequency::M8;
    spim_config.mode = spim::MODE_0;
    spim_config.bit_order = spim::BitOrder::MsbFirst;

    let spi_device =
        legacy_common::utils::make_spi_dev(spi, irqs, sck, mosi, miso, cs, spim_config);

    let mut imu: Bmi2<_, _, BUFFER> = Bmi2::new_spi(spi_device, Delay, Burst::new(BURST)).await;

    let chip_id = imu.get_chip_id().await?;
    defmt::info!("BMI270 chip id: {}", chip_id);

    imu.init(&config::BMI270_CONFIG_FILE).await?;
    imu.disable_power_save().await?;
    imu.set_acc_conf(AccConf {
        odr: Odr::Odr800,
        bwp: AccBwp::NormAvg4,
        filter_perf: PerfMode::Perf,
    })
    .await?;
    imu.set_gyr_conf(GyrConf {
        odr: Odr::Odr800,
        bwp: GyrBwp::Norm,
        filter_perf: PerfMode::Perf,
        noise_perf: PerfMode::Perf,
    })
    .await?;
    imu.set_acc_range(AccRange::Range16g).await?;
    imu.set_gyr_range(GyrRange {
        range: GyrRangeVal::Range2000,
        ois_range: OisRange::Range250,
    })
    .await?;
    // INT1 is low while the FIFO holds at least one sample.
    imu.set_fifo_wtm(fifo::SAMPLE_FRAME as u16).await?;
    let unmapped = || MapData {
        ffull: false,
        fwm: false,
        drdy: false,
        err: false,
    };
    imu.set_int_map_data(IntMapData {
        int1: MapData {
            fwm: true,
            ..unmapped()
        },
        int2: unmapped(),
    })
    .await?;
    imu.set_int1_io_ctrl(IntIoCtrl {
        level: OutputLevel::ActiveLow,
        od: OutputBehavior::PushPull,
        output_en: true,
        input_en: false,
    })
    .await?;
    imu.set_int_latch(IntLatch::None).await?;
    imu.set_pwr_ctrl(PwrCtrl {
        acc_en: true,
        gyr_en: true,
        aux_en: false,
        temp_en: false,
    })
    .await?;
    // The FIFO starts once the samples are good.
    Timer::after(START_UP).await;
    imu.set_fifo_conf(FifoConf {
        stop_on_full: false,
        time_enable: false,
        tag_int1_en: FifoTagIntEnable::IntEdge,
        tag_int2_en: FifoTagIntEnable::IntEdge,
        header_enable: true,
        aux_enable: false,
        acc_enable: true,
        gyr_enable: true,
    })
    .await?;

    let mut imu = VmImu {
        // The driver cannot read the FIFO.
        spi: imu.release(),
        buffer: [0; BUFFERED_SAMPLES * fifo::SAMPLE_FRAME],
        unread: 0..0,
        next: None,
        ts_micros: 0,
        cross_axis: 0,
    };
    imu.read_cross_axis().await.map_err(Error::Comm)?;
    defmt::info!("BMI270 cross-axis factor: {}/512", imu.cross_axis);
    Ok((imu, VmImuInterrupt { irq }))
}
