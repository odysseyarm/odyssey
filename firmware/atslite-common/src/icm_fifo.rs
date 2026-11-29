//! ICM-42688-P FIFO discontinuity recovery for both ATSlite boards.

#[derive(Debug)]
pub struct Recovery {
    epoch_micros: u64,
    pending: bool,
}

impl Recovery {
    pub fn new(epoch_micros: u64) -> Self {
        Self {
            epoch_micros,
            pending: false,
        }
    }

    pub fn observe_status(&mut self, status: u8) {
        // DS-000347 §14.21: FIFO_FULL_INT clears on read, so latch until flush succeeds.
        self.pending |= status & 0x02 != 0;
    }

    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Call only after a successful FIFO flush. Returns elapsed host microseconds, wrapping at 2^32.
    pub fn flushed(&mut self, now_micros: u64) -> u32 {
        self.pending = false;
        now_micros.wrapping_sub(self.epoch_micros) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::Recovery;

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
}
