//! The motion sensor's clock, read through the clock of the chip that reads the sensor.

use core::cell::Cell;

/// A larger step than this means that one of the clocks restarted.
const JUMP_US: i32 = 50_000;

#[derive(Clone, Copy, Debug)]
struct Pair {
    sample_end: u32,
    /// The chip's clock minus the sensor's.
    offset: u32,
}

/// Converts the chip's clock to the motion sensor's, for sensors that have no clock of their own.
///
/// The camera's frames get their time this way. Both clocks count microseconds, and wrap.
///
/// Since: Unreleased.
#[derive(Debug, Default)]
pub struct MotionClock(Cell<Option<Pair>>);

impl MotionClock {
    /// How much faster than the sensor's clock another clock may run: a 32nd, or 3%. A sensor
    /// without a crystal can be off by 1% to 2%.
    pub const MAX_DRIFT: u32 = 32;

    /// Notes that a sample which ends at `sample_end` on the sensor's clock was read at `read_at`
    /// on the chip's.
    ///
    /// Since: Unreleased.
    pub fn sampled(&self, sample_end: u32, read_at: u32) {
        let offset = read_at.wrapping_sub(sample_end);
        let offset = match self.0.get() {
            Some(last) => {
                let change = offset.wrapping_sub(last.offset) as i32;
                // A read can only be late, and then the offset looks too large. So it follows a
                // smaller one at once, and a larger one no faster than the clocks can drift.
                let drift = (sample_end.wrapping_sub(last.sample_end) / Self::MAX_DRIFT) as i32;
                if change.unsigned_abs() > JUMP_US.unsigned_abs() {
                    offset
                } else {
                    last.offset.wrapping_add_signed(change.min(drift.max(0)))
                }
            }
            None => offset,
        };
        self.0.set(Some(Pair { sample_end, offset }));
    }

    /// Returns what the sensor's clock showed at `time` on the chip's clock, or `None` before
    /// the first sample.
    ///
    /// Since: Unreleased.
    pub fn at(&self, time: u32) -> Option<u32> {
        self.0.get().map(|last| time.wrapping_sub(last.offset))
    }
}

#[cfg(test)]
mod tests {
    use super::MotionClock;

    /// Where the sensor's clock stands when the chip's clock shows zero. Both wrap in the tests.
    const SENSOR_START: u32 = u32::MAX - 20_000;

    #[test]
    fn a_late_read_hardly_moves_the_clock() {
        let clock = MotionClock::default();
        assert_eq!(clock.at(5), None);
        for ms in 1..100 {
            let time = ms * 1_000;
            let late = if ms % 10 == 0 { 2_000 } else { 100 };
            clock.sampled(SENSOR_START.wrapping_add(time), time + late);
            let shown = clock.at(time).expect("has a sample");
            let error = SENSOR_START.wrapping_add(time).wrapping_sub(shown);
            // The read itself, and 1/32 of the one late sample.
            assert!((100..=131).contains(&error), "{error} us at {ms} ms");
        }
    }

    #[test]
    fn it_follows_a_sensor_whose_clock_is_off_by_two_percent() {
        for tick in [9_800, 10_200] {
            let clock = MotionClock::default();
            for i in 1..500_u32 {
                let end = SENSOR_START.wrapping_add(i * tick);
                clock.sampled(end, i * 10_000 + 150);
                let shown = clock.at(i * 10_000).expect("has a sample");
                assert_eq!(end.wrapping_sub(shown), 150, "{tick} at {i}");
            }
        }
    }

    #[test]
    fn a_clock_that_restarts_is_picked_up_at_once() {
        let clock = MotionClock::default();
        clock.sampled(1_000, 900_000);
        clock.sampled(700_000, 901_000);
        assert_eq!(clock.at(902_000), Some(701_000));
    }
}
