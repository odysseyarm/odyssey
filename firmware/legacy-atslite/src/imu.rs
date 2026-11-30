use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pin, Pull};
use embassy_nrf::gpiote::{self, OutputChannelPolarity};
use embassy_nrf::mode::Async;
use embassy_nrf::peripherals::{P0_21, SPIM4};
use embassy_nrf::ppi::{self, Ppi};
use embassy_nrf::timer::{self, Timer};
use embassy_nrf::{Peri, interrupt, spim};
use embassy_time::{Delay, Instant};
use embedded_hal_bus::spi::ExclusiveDevice;
use icm426xx::{ICM42688, Ready};

/// FIFO read header word, then room for 16 packets of 20 bytes.
const FIFO_WORDS: usize = 1 + 16 * 5;

/// Since: Odyssey Desktop 0.7.0.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct AtsliteImu {
    inner: ICM42688<ExclusiveDevice<spim::Spim<'static, Async>, Output<'static>, Delay>, Ready>,
    buffer: [u32; FIFO_WORDS],
    packet_count: usize,
    next_packet: usize,
    // Sum of FIFO timestamp deltas, in microseconds.
    ts_micros: u32,
    recovery: atslite_common::icm_fifo::Recovery,
}

/// Since: Odyssey Desktop 0.7.0.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct AtsliteImuInterrupt {
    int1: Input<'static, Async>,
}

/// Since: Odyssey Desktop 0.7.0.
#[derive(Debug)]
pub struct ImuError;

impl legacy_common::platform::Imu for AtsliteImu {
    type Error = ImuError;
    type Interrupt = AtsliteImuInterrupt;

    fn read_data(
        &mut self,
    ) -> impl Future<Output = Result<legacy_common::platform::ImuData, Self::Error>> {
        async move {
            if self.next_packet >= self.packet_count && !self.recovery.pending() {
                // Packets beyond the buffer stay in the FIFO for the next read.
                self.packet_count = self
                    .inner
                    .read_fifo(&mut self.buffer)
                    .await
                    .map_err(|_| ImuError)?
                    .min((FIFO_WORDS - 1) / 5);
                self.next_packet = 0;
                self.recovery
                    .observe_status(bytemuck::cast_slice::<u32, u8>(&self.buffer)[1]);
            }
            if self.recovery.pending() {
                self.packet_count = 0;
                self.inner
                    .ll()
                    .bank::<0>()
                    .signal_path_reset()
                    .async_modify(|w| w.fifo_flush(1))
                    .await
                    .map_err(|_| ImuError)?;
                self.ts_micros = self.recovery.flushed(Instant::now().as_micros());
                defmt::warn!("ICM FIFO full; discarded backlog and resynced timestamp");
                return Err(ImuError);
            }
            if self.packet_count == 0 {
                return Err(ImuError);
            }

            let start = 4 + self.next_packet * 20;
            self.next_packet += 1;
            let pkt = bytemuck::from_bytes::<icm426xx::fifo::FifoPacket4>(
                &bytemuck::cast_slice(&self.buffer)[start..start + 20],
            );

            // Raw axes. Common applies the axis transforms via the Platform
            // trait. i32 because the 20-bit samples do not fit an i16.
            let ax = pkt.accel_data_x();
            let ay = pkt.accel_data_y();
            let az = pkt.accel_data_z();

            let gx = pkt.gyro_data_x();
            let gy = pkt.gyro_data_y();
            let gz = pkt.gyro_data_z();

            // The FIFO timestamp is the delta since the last sample in CLKIN
            // ticks (32 kHz): µs = ticks * 1000 / 32.
            let timestamp_delta = 1000 * (pkt.timestamp() as u32) / 32;
            self.ts_micros = self.ts_micros.wrapping_add(timestamp_delta);
            self.recovery
                .sampled(self.ts_micros, Instant::now().as_micros());

            Ok(legacy_common::platform::ImuData {
                accel: [ax, ay, az],
                gyro: [gx, gy, gz],
                timestamp_micros: self.ts_micros,
            })
        }
    }

    fn has_pending_data(&self) -> bool {
        self.recovery.pending() || self.next_packet < self.packet_count
    }
}

impl legacy_common::platform::ImuInterrupt for AtsliteImuInterrupt {
    fn wait(&mut self) -> impl Future<Output = ()> {
        self.int1.wait_for_low()
    }
}

/// Sums the 1 kHz samples into one report per `accel_odr`.
///
/// Since: Unreleased.
#[derive(Default, Debug)]
pub struct AtsliteImuReporter(odyssey_cv::imu::Integrator);

impl legacy_common::platform::ImuReporter for AtsliteImuReporter {
    fn push(
        &mut self,
        timestamp: u32,
        accel: nalgebra::Vector3<f32>,
        gyro: nalgebra::Vector3<f32>,
        report_hz: u16,
    ) -> Option<odyssey_protocol::AccelReport> {
        let motion = self.0.push(timestamp, accel, gyro, report_hz)?;
        Some(odyssey_protocol::AccelReport {
            timestamp,
            duration_us: motion.duration_us,
            accel: motion.accel,
            gyro: motion.gyro,
        })
    }
}

const VALID_ODRS_ICM42688: &[(u16, icm426xx::config::AccelOdr)] = {
    use icm426xx::config::AccelOdr;
    &[
        (2, AccelOdr::_1_5625Hz),
        (3, AccelOdr::_3_125Hz),
        (6, AccelOdr::_6_25Hz),
        (13, AccelOdr::_12_5Hz),
        (25, AccelOdr::_25Hz),
        (50, AccelOdr::_50Hz),
        (100, AccelOdr::_100Hz),
        (200, AccelOdr::_200Hz),
        (500, AccelOdr::_500Hz),
        (1000, AccelOdr::_1kHz),
        (2000, AccelOdr::_2kHz),
        (4000, AccelOdr::_4kHz),
        (8000, AccelOdr::_8kHz),
        (16000, AccelOdr::_16kHz),
        (32000, AccelOdr::_32kHz),
    ]
};

fn nearest_odr_index(hz: u16) -> usize {
    let mut best = 0;
    for (i, &(val, _)) in VALID_ODRS_ICM42688.iter().enumerate() {
        let curr_diff = (hz as i32 - VALID_ODRS_ICM42688[best].0 as i32).unsigned_abs();
        let new_diff = (hz as i32 - val as i32).unsigned_abs();
        if new_diff < curr_diff {
            best = i;
        }
    }
    best
}

/// Since: Odyssey Desktop 0.7.0.
pub fn round_accel_odr_hz(hz: u16) -> u16 {
    VALID_ODRS_ICM42688[nearest_odr_index(hz)].0
}

/// Since: Odyssey Desktop 0.7.0.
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
) -> (AtsliteImu, AtsliteImuInterrupt)
where
    crate::Irqs: interrupt::typelevel::Binding<
            <SPIM4 as spim::Instance>::Interrupt,
            spim::InterruptHandler<SPIM4>,
        >,
{
    let int1 = Input::new_async(int1, crate::Irqs, Pull::None);
    let cs = Output::new(cs, Level::High, OutputDrive::Standard);
    let clkin_ch = gpiote::OutputChannel::new(
        clkin_gpiote_ch,
        clkin,
        Level::Low,
        OutputDrive::Standard,
        OutputChannelPolarity::Toggle,
    );

    // Generate a 32 kHz clock on CLKIN
    let timer = Timer::new(clkin_timer_instance);
    timer.set_frequency(timer::Frequency::F8MHz);
    let cc = timer.cc(0);
    cc.write(125);
    cc.short_compare_clear();
    let mut ppi_ch = Ppi::new_one_to_one(clkin_ppi_ch, cc.event_compare(), clkin_ch.task_out());
    ppi_ch.enable();
    timer.start();
    timer.persist();
    ppi_ch.persist();
    clkin_ch.persist();

    let mut spim_config = spim::Config::default();
    spim_config.frequency = spim::Frequency::M8;
    spim_config.mode = spim::MODE_3;
    spim_config.bit_order = spim::BitOrder::MsbFirst;
    let spim = spim::Spim::new(spim_instance, sck, mosi, miso, crate::Irqs, spim_config);

    let Ok(spi_device) = ExclusiveDevice::new(spim, cs, Delay);
    let imu = ICM42688::new(spi_device);
    let mut imu_config = icm426xx::Config::default();
    {
        use icm426xx::config::{AccelMode, Drive, GyroOdr, Pin9Function, Polarity};
        // Sampled faster than reported; object mode sums the samples into each report.
        imu_config.gyro.odr = GyroOdr::_1kHz;
        imu_config.accel.odr = icm426xx::config::AccelOdr::_1kHz;
        imu_config.accel.mode = AccelMode::LowNoise;
        imu_config.int1.drive = Drive::PushPull;
        imu_config.int1.polarity = Polarity::ActiveLow;
        imu_config.pin9.function = Pin9Function::CLKIN;
        imu_config.fifo_watermark = 1;
    }
    let imu = imu.initialize(Delay, imu_config).await.unwrap();

    defmt::info!("ICM42688 initialized");

    (
        AtsliteImu {
            inner: imu,
            buffer: [0; FIFO_WORDS],
            packet_count: 0,
            next_packet: 0,
            ts_micros: 0,
            recovery: atslite_common::icm_fifo::Recovery::new(Instant::now().as_micros()),
        },
        AtsliteImuInterrupt { int1 },
    )
}
