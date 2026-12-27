//! LSM6DSV320X low-g accelerometer and gyroscope adapter.

use defmt::Format;
use embassy_time::{Delay, Duration, Timer};
use embedded_hal::spi::{Operation, SpiDevice};
use embedded_hal_bus::spi::ExclusiveDevice;

use crate::object_mode::{ImuData, ImuSensor};

/// SPI device used by lite1 SERIAL1.
pub type LsmSpiDevice = ExclusiveDevice<
    embassy_nrf::spim::Spim<'static, embassy_nrf::mode::Async>,
    embassy_nrf::gpio::Output<'static>,
    Delay,
>;

const WHO_AM_I: u8 = 0x0f;
const EXPECTED_ID: u8 = 0x73;
const FIFO_CTRL1: u8 = 0x07;
const FIFO_CTRL3: u8 = 0x09;
const FIFO_CTRL4: u8 = 0x0a;
const FIFO_STATUS1: u8 = 0x1b;
const FIFO_DATA_OUT_TAG: u8 = 0x78;
const CTRL1_XL: u8 = 0x10;
const CTRL2_G: u8 = 0x11;
const CTRL3_C: u8 = 0x12;
const IF_CFG: u8 = 0x03;
const CTRL6: u8 = 0x15;
const CTRL8: u8 = 0x17;
const INT1_CTRL: u8 = 0x0d;
const CTRL1_XL_HG: u8 = 0x4e;
const INTERNAL_FREQ_FINE: u8 = 0x4f;
const FUNCTIONS_ENABLE: u8 = 0x50;
const TIMESTAMP0: u8 = 0x40;
const HAODR_CFG: u8 = 0x62;
// DS14623 Rev 2 Table 3 and Tables 152-153: sensitivities, timestamp rate.
const TIMESTAMP_RATE_HZ: u64 = 46_080;
const TIMESTAMP_FINE_SCALE: i64 = 13;
const ACCEL_MG_PER_LSB: f32 = 0.488;
const GYRO_DPS_PER_LSB: f32 = 0.07;
const G_MS2: f32 = 9.806_65;

/// How long the filters take to settle at 1000 Hz: 70 ms, then 9 samples (AN6119, tables 27-28).
const START_UP: Duration = Duration::from_millis(80);
/// How much later a rotation shows in the samples than it would in plain means over each
/// sample's time. The gyro's filter shifts 20 Hz by 10.9° (AN6119, table 24), which is 1.5 ms. A
/// mean lags by half a sample, 0.5 ms.
const LATENCY_US: u32 = 1_000;

/// The FIFO holds words of a tag and three 16-bit values.
const WORD: usize = 7;
/// A sample is a gyro, an accelerometer and a timestamp word.
const WORDS_PER_SAMPLE: usize = 3;
const BUFFERED_WORDS: usize = 4 * WORDS_PER_SAMPLE;
const FIFO_POLLS: u8 = 20;
const TIMESTAMP_SCALE_Q16: u64 = 10_000_000_000 * 65_536;

#[derive(Debug, Format)]
pub enum LsmError {
    Spi,
    WrongWhoAmI,
    ResetTimeout,
    NoFreshSample,
}

#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct Lsm6dsv320xSensor {
    spi: LsmSpiDevice,
    timestamp_tick_us_q16: u32,
    last_timestamp_raw: u32,
    timestamp_fraction_q16: u16,
    timestamp_micros: u32,
    words: [[u8; WORD]; BUFFERED_WORDS],
    word_count: usize,
    next_word: usize,
    slot: Slot,
}

/// What the FIFO words of one sample have given so far. Their order is not documented.
#[derive(Default)]
struct Slot {
    /// The two-bit counter that all words of a sample share.
    count: u8,
    gyro: Option<[i16; 3]>,
    accel: Option<[i16; 3]>,
    timestamp: Option<u32>,
}

impl Slot {
    /// Returns the raw gyro, accelerometer and timestamp once all three are in.
    fn push(&mut self, word: &[u8; WORD]) -> Option<([i16; 3], [i16; 3], u32)> {
        let [tag, data @ ..] = word;
        let count = tag >> 1 & 0x03;
        if count != self.count {
            // After an overrun, the oldest sample can lack words.
            *self = Self {
                count,
                ..Self::default()
            };
        }
        let [a, b, c, d, e, f] = *data;
        let axes = [[a, b], [c, d], [e, f]].map(i16::from_le_bytes);
        match tag >> 3 {
            0x01 => self.gyro = Some(axes),
            0x02 => self.accel = Some(axes),
            0x04 => self.timestamp = Some(u32::from_le_bytes([a, b, c, d])),
            _ => {}
        }
        let sample = (self.gyro?, self.accel?, self.timestamp?);
        *self = Self {
            count,
            ..Self::default()
        };
        Some(sample)
    }
}

impl Lsm6dsv320xSensor {
    pub fn standby(spi: &mut LsmSpiDevice) -> Result<(), LsmError> {
        check_id(spi)?;
        // Reset disables all ODRs, FIFO and interrupt routes after an MCU-only reset.
        reset(spi)
    }

    /// Starts 1000 samples a second, as from the ICM-42688-P.
    pub async fn initialize(mut spi: LsmSpiDevice) -> Result<Self, LsmError> {
        check_id(&mut spi)?;
        reset(&mut spi)?;
        // The sensors have to stay off this long if they ran in high-accuracy mode before.
        Timer::after_micros(500).await;

        for (register, clear, set) in [
            (CTRL3_C, 0, 0x44),
            (CTRL6, 0x07, 0x04),
            (CTRL8, 0x03, 0x03),
            (IF_CFG, 0, 0x10),
            (FUNCTIONS_ENABLE, 0, 0x40),
        ] {
            let mut value = [0];
            read_regs(&mut spi, register, &mut value)?;
            write_reg(&mut spi, register, (value[0] & !clear) | set)?;
        }
        for (register, value) in [
            // The FIFO takes both sensors and a timestamp for every sample, and INT1 stays
            // active while it holds a whole one.
            (FIFO_CTRL1, WORDS_PER_SAMPLE as u8),
            (FIFO_CTRL3, 0x99),
            (INT1_CTRL, 0x08),
            // High-accuracy mode offers 1000 Hz, within 1%. The other modes offer 960 Hz.
            (HAODR_CFG, 0x01),
            (CTRL1_XL, 0x19),
            (CTRL2_G, 0x19),
        ] {
            write_reg(&mut spi, register, value)?;
        }
        // The chip cannot hold back unsettled samples in high-accuracy mode. So the FIFO starts
        // once they have passed.
        Timer::after(START_UP).await;

        let mut freq_fine = [0];
        read_regs(&mut spi, INTERNAL_FREQ_FINE, &mut freq_fine)?;
        let timestamp_tick_us_q16 = timestamp_tick_us_q16(freq_fine[0] as i8);
        let mut ts = [0; 4];
        read_regs(&mut spi, TIMESTAMP0, &mut ts)?;
        // Continuous mode, with a timestamp for every sample.
        write_reg(&mut spi, FIFO_CTRL4, 0x46)?;

        Ok(Self {
            spi,
            timestamp_tick_us_q16,
            last_timestamp_raw: u32::from_le_bytes(ts),
            timestamp_fraction_q16: 0,
            timestamp_micros: 0,
            words: [[0; WORD]; BUFFERED_WORDS],
            word_count: 0,
            next_word: 0,
            slot: Slot::default(),
        })
    }

    /// Reads what the FIFO holds, as far as the buffer goes.
    fn read_fifo(&mut self) -> Result<(), LsmError> {
        let mut status = [0; 2];
        read_regs(&mut self.spi, FIFO_STATUS1, &mut status)?;
        let (words, overrun) = fifo_level(status);
        if overrun {
            self.slot = Slot::default();
        }
        self.next_word = 0;
        self.word_count = 0;
        let count = words.min(BUFFERED_WORDS);
        if count != 0 {
            // The address wraps from the end of a word to its tag.
            let bytes = self.words[..count].as_flattened_mut();
            read_regs(&mut self.spi, FIFO_DATA_OUT_TAG, bytes)?;
        }
        self.word_count = count;
        Ok(())
    }

    fn next_sample(&mut self) -> Option<([i16; 3], [i16; 3], u32)> {
        while self.next_word < self.word_count {
            let sample = self.slot.push(&self.words[self.next_word]);
            self.next_word += 1;
            if sample.is_some() {
                return sample;
            }
        }
        None
    }
}

impl ImuSensor for Lsm6dsv320xSensor {
    type Error = LsmError;

    async fn read_data(&mut self) -> Result<ImuData, Self::Error> {
        let mut polls = 0;
        let (gyro_raw, accel_raw, raw_timestamp) = loop {
            if let Some(sample) = self.next_sample() {
                break sample;
            }
            self.read_fifo()?;
            if self.word_count == 0 {
                polls += 1;
                if polls == FIFO_POLLS {
                    return Err(LsmError::NoFreshSample);
                }
                Timer::after_micros(100).await;
            }
        };
        let ticks = raw_timestamp.wrapping_sub(self.last_timestamp_raw);
        let (delta_us, fraction_q16) = elapsed_us(
            ticks,
            self.timestamp_tick_us_q16,
            self.timestamp_fraction_q16,
        );
        self.timestamp_micros = self.timestamp_micros.wrapping_add(delta_us);
        self.timestamp_fraction_q16 = fraction_q16;
        self.last_timestamp_raw = raw_timestamp;

        let accel = accel_raw.map(acceleration_ms2);
        let gyro = gyro_raw.map(angular_rate_rads);
        Ok(ImuData {
            accel: board_frame(accel),
            gyro: board_frame(gyro),
            timestamp_micros: self.timestamp_micros,
        })
    }

    fn has_pending_data(&self) -> bool {
        self.next_word < self.word_count
    }

    fn latency_us(&self) -> u32 {
        LATENCY_US
    }
}

// Blocking register bursts (at most 85 bytes, 85 us) avoid oversized async state machines.
fn read_regs(spi: &mut LsmSpiDevice, register: u8, bytes: &mut [u8]) -> Result<(), LsmError> {
    let address = [register | 0x80];
    spi.transaction(&mut [Operation::Write(&address), Operation::Read(bytes)])
        .map_err(|_| LsmError::Spi)
}

fn write_reg(spi: &mut LsmSpiDevice, register: u8, value: u8) -> Result<(), LsmError> {
    let bytes = [register, value];
    spi.transaction(&mut [Operation::Write(&bytes)])
        .map_err(|_| LsmError::Spi)
}

fn check_id(spi: &mut LsmSpiDevice) -> Result<(), LsmError> {
    let mut id = [0];
    read_regs(spi, WHO_AM_I, &mut id)?;
    if id[0] == EXPECTED_ID {
        Ok(())
    } else {
        Err(LsmError::WrongWhoAmI)
    }
}

fn reset(spi: &mut LsmSpiDevice) -> Result<(), LsmError> {
    for register in [CTRL1_XL, CTRL2_G, CTRL1_XL_HG] {
        write_reg(spi, register, 0)?;
    }
    write_reg(spi, CTRL3_C, 0x01)?;
    for attempt in 0..4 {
        let mut ctrl3 = [0];
        read_regs(spi, CTRL3_C, &mut ctrl3)?;
        if ctrl3[0] & 0x01 == 0 {
            return Ok(());
        }
        if attempt < 3 {
            embassy_time::block_for(Duration::from_micros(150));
        }
    }
    Err(LsmError::ResetTimeout)
}

fn timestamp_tick_us_q16(freq_fine: i8) -> u32 {
    let scale = 10_000 + TIMESTAMP_FINE_SCALE * i64::from(freq_fine);
    let denominator = TIMESTAMP_RATE_HZ * scale as u64;
    ((TIMESTAMP_SCALE_Q16 + denominator / 2) / denominator) as u32
}

/// Returns how many words the FIFO holds, and whether it lost any since the last look.
fn fifo_level([low, high]: [u8; 2]) -> (usize, bool) {
    (
        usize::from(u16::from_le_bytes([low, high & 0x01])),
        high & 0x08 != 0,
    )
}

fn elapsed_us(ticks: u32, tick_us_q16: u32, fraction_q16: u16) -> (u32, u16) {
    let elapsed_q16 = u64::from(ticks) * u64::from(tick_us_q16) + u64::from(fraction_q16);
    ((elapsed_q16 >> 16) as u32, elapsed_q16 as u16)
}

fn acceleration_ms2(raw: i16) -> f32 {
    raw as f32 * ACCEL_MG_PER_LSB * 0.001 * G_MS2
}

fn angular_rate_rads(raw: i16) -> f32 {
    (raw as f32 * GYRO_DPS_PER_LSB).to_radians()
}

// TODO: Confirm that the LSM6DSV320X axes map to board [y, x, -z], from the PCB orientation or a
// six-axis measurement on hardware. This mapping assumes it.
fn board_frame([x, y, z]: [f32; 3]) -> [f32; 3] {
    [y, x, -z]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_sensor_ranges_and_board_axes() {
        let accel_x = acceleration_ms2(i16::MAX);
        let accel_z = acceleration_ms2(2048);
        let gyro_x = angular_rate_rads(28_571);
        assert!((accel_x - 156.811_24).abs() < 0.000_1);
        assert!((gyro_x.to_degrees() - 2000.0).abs() < 0.1);
        assert_eq!(
            board_frame([accel_x, 0.0, accel_z]),
            [0.0, accel_x, -accel_z]
        );
        assert_eq!(board_frame([gyro_x, 0.0, 0.0]), [0.0, gyro_x, 0.0]);
    }

    fn word(sensor: u8, count: u8, data: [u8; 6]) -> [u8; WORD] {
        let [a, b, c, d, e, f] = data;
        [sensor << 3 | count << 1, a, b, c, d, e, f]
    }

    #[test]
    fn a_sample_is_complete_with_its_three_words_in_any_order() {
        let gyro = |count| word(0x01, count, [0x00, 0x80, 0xff, 0x7f, 1, 0]);
        let accel = |count| word(0x02, count, [2, 0, 3, 0, 4, 0]);
        let time = |count| word(0x04, count, [1, 2, 3, 4, 0, 0x99]);
        let sample = Some(([i16::MIN, i16::MAX, 1], [2, 3, 4], 0x0403_0201));
        let mut slot = Slot::default();
        for (count, words) in [
            (0, [gyro(0), accel(0), time(0)]),
            (1, [time(1), gyro(1), accel(1)]),
        ] {
            let [first, second, third] = words;
            assert_eq!(slot.push(&first), None, "sample {count}");
            assert_eq!(slot.push(&second), None, "sample {count}");
            assert_eq!(slot.push(&third), sample, "sample {count}");
        }
        // The rest of sample 2 is lost.
        assert_eq!(slot.push(&gyro(2)), None);
        assert_eq!(slot.push(&accel(3)), None);
        assert_eq!(slot.push(&time(3)), None);
        assert_eq!(slot.push(&gyro(3)), sample);
    }

    #[test]
    fn fifo_level_has_nine_bits_and_a_lost_flag() {
        assert_eq!(fifo_level([3, 0x80]), (3, false));
        assert_eq!(fifo_level([1, 0x01]), (257, false));
        assert_eq!(fifo_level([0, 0x69]), (256, true));
    }

    #[test]
    fn timestamp_counter_wrap_and_fine_calibration() {
        let delta = 3u32.wrapping_sub(u32::MAX - 1);
        let tick_scale = timestamp_tick_us_q16(0);
        let (elapsed, _) = elapsed_us(delta, tick_scale, 0);
        assert_eq!(delta, 5);
        assert_eq!(elapsed, 108);
        assert!(timestamp_tick_us_q16(100) < tick_scale);
    }
}
