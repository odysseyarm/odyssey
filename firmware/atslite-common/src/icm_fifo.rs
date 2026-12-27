//! The ICM-42688-P of both ATSlite boards: start, 32 kHz CLKIN, and samples from its FIFO with
//! recovery after an overflow. The boards map the axes, as they mount the chip differently.

use bytemuck::{cast_slice, from_bytes};
use defmt::Format;
use embassy_nrf::Peri;
use embassy_nrf::gpio::{Level, OutputDrive};
use embassy_nrf::gpiote::{self, OutputChannel, OutputChannelPolarity};
use embassy_nrf::ppi::{self, Ppi};
use embassy_nrf::timer::{self, Timer};
use embassy_time::{Delay, Duration, Instant};
use embedded_hal_async::spi::SpiDevice;
use icm426xx::fifo::FifoPacket4;
use icm426xx::{ICM42688, Icm42688, InterruptPolarity, OutputDataRate, Pin9Function, Ready};
use static_cell::ConstStaticCell;

/// Scale of [`IcmSample::accel`]. A 20-bit packet always covers ±16 g, whatever range is
/// configured (DS-000347, FIFO packet structure).
pub const ACCEL_LSB_PER_G: f32 = 32_768.0;
/// Scale of [`IcmSample::gyro`]. A 20-bit packet always covers ±2000 dps.
pub const GYRO_LSB_PER_DPS: f32 = 262.144;

/// How long the gyro takes from enable to drive ready (DS-000347 Table 1). Until then the FIFO
/// holds invalid samples (DS-000347 §14.34), so flush it after this wait.
pub const GYRO_START_UP: Duration = Duration::from_millis(30);

/// Bytes of a packet with 20-bit samples.
const PACKET_BYTES: usize = 20;
/// Packets that one read takes at most.
const READ_PACKETS: usize = 16;
/// Words that the largest read needs.
pub const READ_WORDS: usize = read_words(READ_PACKETS);
/// What an axis reads when the sensor has no valid sample.
const INVALID_AXIS: i32 = -524_288;

/// The ready chip on a board's SPI bus.
pub type IcmDriver<Spi> = ICM42688<Spi, Ready, Icm42688>;

/// The 32 kHz clock on the CLKIN pin, from which the chip takes its timestamps. Stops when
/// dropped, unless it was persisted.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy types without Debug"
)]
pub struct Clkin {
    ppi: Ppi<'static, 1, 1>,
    timer: Timer<'static>,
    pin: OutputChannel<'static>,
}

impl Clkin {
    pub fn start(
        pin: Peri<'static, impl gpiote::GpiotePin>,
        timer: Peri<'static, impl timer::Instance>,
        ppi_ch: Peri<'static, impl ppi::ConfigurableChannel>,
        gpiote_ch: Peri<'static, impl gpiote::Channel>,
    ) -> Self {
        let pin = OutputChannel::new(
            gpiote_ch,
            pin,
            Level::Low,
            OutputDrive::Standard,
            OutputChannelPolarity::Toggle,
        );
        // 8 MHz / 125 gives 64 kHz toggles, a 32 kHz CLKIN square wave.
        let timer = Timer::new(timer);
        timer.set_frequency(timer::Frequency::F8MHz);
        let cc = timer.cc(0);
        cc.write(125);
        cc.short_compare_clear();
        let mut ppi = Ppi::new_one_to_one(ppi_ch, cc.event_compare(), pin.task_out());
        ppi.enable();
        timer.start();
        Self { ppi, timer, pin }
    }

    pub fn persist(self) {
        self.timer.persist();
        self.ppi.persist();
        self.pin.persist();
    }
}

/// Starts the chip and drops the samples from before the gyro was ready. [`Clkin`] has to run.
///
/// # Errors
///
/// Returns what the driver reports, also for a chip that isn't an ICM-42688.
pub async fn start<Spi: SpiDevice>(
    spi: Spi,
) -> Result<IcmDriver<Spi>, icm426xx::Error<Spi::Error>> {
    // Sampled faster than reported; each message carries every sample since the one before it.
    let config = icm426xx::Config {
        rate: OutputDataRate::Hz1000,
        int1_polarity: InterruptPolarity::ActiveLow,
        pin9_function: Pin9Function::Clkin,
        // Interrupt on every packet.
        fifo_watermark: 1,
        ..icm426xx::Config::default()
    };
    let mut driver = ICM42688::new(spi).initialize(Delay, config).await?;
    embassy_time::Timer::after(GYRO_START_UP).await;
    driver.reset_fifo().await?;
    Ok(driver)
}

/// Why [`IcmFifo::next`] has no sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Format)]
pub enum IcmError {
    Spi,
    InvalidData,
    /// Samples were lost. The FIFO was flushed, and the timestamp skips the gap.
    FifoOverflow,
}

/// One sample on the chip's own axes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IcmSample {
    pub accel: [i32; 3],
    pub gyro: [i32; 3],
    pub timestamp_micros: u32,
}

/// Takes samples out of the FIFO, several per SPI transfer when it holds more than one.
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct IcmFifo<Spi> {
    driver: IcmDriver<Spi>,
    buffer: &'static mut [u32; READ_WORDS],
    packet_count: usize,
    next_packet: usize,
    ts_micros: u32,
    ts_quarters: u32,
    recovery: Recovery,
}

impl<Spi: SpiDevice> IcmFifo<Spi> {
    /// # Panics
    ///
    /// Panics when called twice, as a board has one of these chips.
    pub fn new(driver: IcmDriver<Spi>) -> Self {
        static BUFFER: ConstStaticCell<[u32; READ_WORDS]> = ConstStaticCell::new([0; READ_WORDS]);
        Self {
            driver,
            buffer: BUFFER.take(),
            packet_count: 0,
            next_packet: 0,
            ts_micros: 0,
            ts_quarters: 0,
            recovery: Recovery::new(Instant::now().as_micros()),
        }
    }

    /// The next sample. Unless [`Self::has_pending`], wait for the interrupt first.
    ///
    /// # Errors
    ///
    /// Returns why there is no sample. The next call goes on with the packet after it.
    pub async fn next(&mut self) -> Result<IcmSample, IcmError> {
        if self.next_packet >= self.packet_count && !self.recovery.pending() {
            let held = self
                .driver
                .read_fifo_count()
                .await
                .map_err(|_| IcmError::Spi)?;
            // Later packets stay in the FIFO for the next read.
            let (packets, words) = next_read(held);
            self.packet_count = self
                .driver
                .read_fifo(&mut self.buffer[..words])
                .await
                .map_err(|_| IcmError::Spi)?
                .min(packets);
            self.next_packet = 0;
            self.recovery
                .observe_status(cast_slice::<u32, u8>(self.buffer)[1]);
        }
        if self.recovery.pending() {
            self.packet_count = 0;
            self.driver
                .ll()
                .bank::<0>()
                .signal_path_reset()
                .async_modify(|_, w| w.fifo_flush(1))
                .await
                .map_err(|_| IcmError::Spi)?;
            self.ts_micros = self.recovery.flushed(Instant::now().as_micros());
            self.ts_quarters = 0;
            return Err(IcmError::FifoOverflow);
        }
        if self.packet_count == 0 {
            return Err(IcmError::InvalidData);
        }

        // The packets follow the word for the status and count.
        let start = 4 + self.next_packet * PACKET_BYTES;
        let packet = from_bytes(&cast_slice(self.buffer)[start..start + PACKET_BYTES]);
        self.next_packet += 1;
        (self.ts_micros, self.ts_quarters) =
            advance_timestamp(self.ts_micros, self.ts_quarters, packet);
        self.recovery
            .sampled(self.ts_micros, Instant::now().as_micros());
        sample(packet, self.ts_micros)
    }

    /// Whether [`Self::next`] has work without another interrupt.
    pub fn has_pending(&self) -> bool {
        self.recovery.pending() || self.next_packet < self.packet_count
    }
}

/// Adds the time since the packet before, which it counts in periods of CLKIN: 31.25 µs each.
fn advance_timestamp(micros: u32, quarters: u32, packet: &FifoPacket4) -> (u32, u32) {
    let quarters = quarters + 125 * u32::from(packet.timestamp_raw());
    (micros.wrapping_add(quarters / 4), quarters % 4)
}

#[inline(never)]
fn sample(packet: &FifoPacket4, timestamp_micros: u32) -> Result<IcmSample, IcmError> {
    let accel = [
        packet.accel_data_x(),
        packet.accel_data_y(),
        packet.accel_data_z(),
    ];
    let gyro = [
        packet.gyro_data_x(),
        packet.gyro_data_y(),
        packet.gyro_data_z(),
    ];
    if packet.fifo_header & 0xf0 != 0x70
        || accel.contains(&INVALID_AXIS)
        || gyro.contains(&INVALID_AXIS)
    {
        return Err(IcmError::InvalidData);
    }
    Ok(IcmSample {
        accel,
        gyro,
        timestamp_micros,
    })
}

/// A read starts with a word for the status and count.
const fn read_words(packets: usize) -> usize {
    1 + packets * PACKET_BYTES / 4
}

/// How many packets to read from a FIFO that holds `bytes`, and how many words that takes.
///
/// A longer read could take a packet that arrives meanwhile out of the FIFO, and nobody would
/// look at it. It is one packet at least, because only reading data clears the interrupt.
#[must_use]
pub fn next_read(bytes: u16) -> (usize, usize) {
    let packets = (usize::from(bytes) / PACKET_BYTES).clamp(1, READ_PACKETS);
    (packets, read_words(packets))
}

#[derive(Debug)]
pub struct Recovery {
    timestamp_micros: u32,
    observed_micros: u64,
    pending: bool,
}

impl Recovery {
    pub fn new(epoch_micros: u64) -> Self {
        Self {
            timestamp_micros: 0,
            observed_micros: epoch_micros,
            pending: false,
        }
    }

    pub fn sampled(&mut self, timestamp_micros: u32, observed_micros: u64) {
        self.timestamp_micros = timestamp_micros;
        self.observed_micros = observed_micros;
    }

    pub fn observe_status(&mut self, status: u8) {
        // DS-000347 §14.21: FIFO_FULL_INT clears on read, so latch until flush succeeds.
        self.pending |= status & 0x02 != 0;
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Advances the sensor timeline by elapsed host time after the last drained sample.
    pub fn flushed(&mut self, now_micros: u64) -> u32 {
        self.pending = false;
        let timestamp = self
            .timestamp_micros
            .wrapping_add(now_micros.wrapping_sub(self.observed_micros) as u32);
        self.sampled(timestamp, now_micros);
        timestamp
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_keeps_the_signs_and_axes_of_the_chip() {
        let packet = FifoPacket4 {
            fifo_header: 0x78,
            accel_data_y1: 0x08,
            accel_data_z1: 0xf0,
            gyro_data_x1: 0x10,
            ..FifoPacket4::default()
        };
        assert_eq!(
            sample(&packet, 123),
            Ok(IcmSample {
                accel: [0, 32_768, -65_536],
                gyro: [65_536, 0, 0],
                timestamp_micros: 123,
            })
        );
    }

    #[test]
    fn an_empty_or_incomplete_packet_is_no_sample() {
        assert_eq!(
            sample(&FifoPacket4::default(), 0),
            Err(IcmError::InvalidData)
        );
        let packet = FifoPacket4 {
            fifo_header: 0x78,
            accel_data_x1: 0x80,
            ..FifoPacket4::default()
        };
        assert_eq!(sample(&packet, 0), Err(IcmError::InvalidData));
    }

    #[test]
    fn the_timestamp_keeps_its_fraction_and_wraps() {
        let ticks = |ticks: u8| FifoPacket4 {
            timestamp_l: ticks,
            ..FifoPacket4::default()
        };
        let (mut micros, mut quarters) = (0, 0);
        for _ in 0..16 {
            (micros, quarters) = advance_timestamp(micros, quarters, &ticks(31));
            (micros, quarters) = advance_timestamp(micros, quarters, &ticks(33));
        }
        assert_eq!((micros, quarters), (32_000, 0));
        assert_eq!(advance_timestamp(u32::MAX, 3, &ticks(1)), (31, 0));
    }

    #[test]
    fn a_read_takes_what_the_fifo_held_and_no_more() {
        for (bytes, want) in [
            (0, (1, 6)),
            (20, (1, 6)),
            (60, (3, 16)),
            (320, (16, READ_WORDS)),
            (2048, (16, READ_WORDS)),
        ] {
            assert_eq!(next_read(bytes), want, "{bytes}");
        }
    }

    #[test]
    fn full_status_stays_latched_until_flush_succeeds() {
        let mut recovery = Recovery::new(10_000);
        recovery.observe_status(0x0c);
        assert!(!recovery.pending());
        recovery.observe_status(0x02);
        assert!(recovery.pending());
        recovery.observe_status(0);
        assert!(recovery.pending());
        assert_eq!(recovery.flushed(210_000), 200_000);
        assert!(!recovery.pending());
        recovery.observe_status(0);
        assert!(!recovery.pending());
    }

    #[test]
    fn repeated_recovery_uses_elapsed_time_and_wraps() {
        let mut recovery = Recovery::new(5_000);
        recovery.observe_status(2);
        assert_eq!(recovery.flushed(105_000), 100_000);
        recovery.observe_status(2);
        assert_eq!(recovery.flushed(5_000 + u64::from(u32::MAX) + 21), 20);
    }

    #[test]
    fn recovery_keeps_sensor_timeline_when_host_elapsed_differs() {
        let mut recovery = Recovery::new(5_000);
        recovery.sampled(u32::MAX - 999, 1_000_000);
        recovery.observe_status(2);
        assert_eq!(recovery.flushed(1_080_000), 79_000);
        recovery.sampled(89_000, 1_090_000);
        recovery.observe_status(2);
        assert_eq!(recovery.flushed(1_100_000), 99_000);
    }
}
