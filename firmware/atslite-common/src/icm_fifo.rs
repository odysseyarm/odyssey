//! ICM-42688-P FIFO discontinuity recovery for both ATSlite boards.

/// How long the gyro takes from enable to drive ready (DS-000347 Table 1). Until then the FIFO
/// holds invalid samples (DS-000347 §14.34), so flush it after this wait.
pub const GYRO_START_UP: embassy_time::Duration = embassy_time::Duration::from_millis(30);

/// Bytes of a packet with 20-bit samples.
const PACKET_BYTES: usize = 20;
/// Packets that one read takes at most.
const READ_PACKETS: usize = 16;
/// Words that the largest read needs.
pub const READ_WORDS: usize = read_words(READ_PACKETS);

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
    use super::{READ_WORDS, Recovery, next_read};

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
