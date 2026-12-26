//! What a read of the BMI270's FIFO holds (BST-BMI270-DS000 rev. 1.5, section 4.7.1).

/// A header, then three gyro and three accelerometer axes of 16 bits.
pub(super) const SAMPLE_FRAME: usize = 1 + 12;

/// One gyro and accelerometer sample in raw counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Sample {
    pub(super) gyro: [i16; 3],
    pub(super) accel: [i16; 3],
    /// How many sample periods lie between this sample and the one before it. More than one if
    /// the FIFO overflowed.
    pub(super) periods: u32,
}

impl Sample {
    /// The gyro's counts without the part of the Z rate that shows in X, `cross_axis` in 512
    /// (section 4.6.10).
    pub(super) fn corrected_gyro(&self, cross_axis: i8) -> [i32; 3] {
        let [x, y, z] = self.gyro.map(i32::from);
        // A clipped reading has to stay one, so that the hub can tell.
        let clipped = matches!(self.gyro[0], i16::MIN | i16::MAX);
        let leak = if clipped {
            0
        } else {
            i32::from(cross_axis) * z / 512
        };
        [x - leak, y, z]
    }
}

/// The signed 7-bit factor in the low byte of the register `GYR_CAS`.
pub(super) fn cross_axis(register: u8) -> i8 {
    (register << 1).cast_signed() >> 1
}

/// Takes the frames up to the next sample off `bytes`.
///
/// Returns `None` if no whole sample is left. The sensor sends a frame that was cut off again.
pub(super) fn next_sample(bytes: &mut &[u8]) -> Option<Sample> {
    let mut periods = 1;
    loop {
        let (&header, rest) = bytes.split_first()?;
        // The lowest two bits tag external events.
        match header & 0xfc {
            0x8c => {
                let (axes, rest) = rest.split_first_chunk::<{ SAMPLE_FRAME - 1 }>()?;
                *bytes = rest;
                let axis = |i: usize| i16::from_le_bytes([axes[2 * i], axes[2 * i + 1]]);
                return Some(Sample {
                    gyro: [axis(0), axis(1), axis(2)],
                    accel: [axis(3), axis(4), axis(5)],
                    periods,
                });
            }
            // The number of samples that an overflow dropped.
            0x40 => {
                let (&skipped, rest) = rest.split_first()?;
                periods += u32::from(skipped);
                *bytes = rest;
            }
            // A change of the configuration, such as turning the FIFO on.
            0x48 => *bytes = rest.get(4..)?,
            _ => {
                *bytes = &[];
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec::Vec;

    use super::{Sample, cross_axis, next_sample};

    fn frame(first: i16) -> Vec<u8> {
        let axes = (first..first + 6).flat_map(i16::to_le_bytes);
        std::iter::once(0x8c).chain(axes).collect()
    }

    fn sample(first: i16, periods: u32) -> Sample {
        Sample {
            gyro: [first, first + 1, first + 2],
            accel: [first + 3, first + 4, first + 5],
            periods,
        }
    }

    fn all(mut bytes: &[u8]) -> Vec<Sample> {
        std::iter::from_fn(|| next_sample(&mut bytes)).collect()
    }

    #[test]
    fn samples_come_out_in_order_and_a_cut_off_one_waits() {
        let turned_on = [0x48, 0, 1, 2, 3];
        let bytes = [&turned_on[..], &frame(-300), &frame(20), &frame(50)[..7]].concat();
        assert_eq!(all(&bytes), [sample(-300, 1), sample(20, 1)]);
    }

    #[test]
    fn the_time_of_dropped_samples_is_kept() {
        let bytes = [&[0x40, 9][..], &frame(1), &frame(2)].concat();
        assert_eq!(all(&bytes), [sample(1, 10), sample(2, 1)]);
    }

    #[test]
    fn the_z_rate_is_taken_out_of_x() {
        let turning = |x, z| Sample {
            gyro: [x, 7, z],
            ..sample(0, 1)
        };
        // Bit 7 is reserved.
        for (register, factor) in [(0x05, 5), (0x85, 5), (0x7f, -1), (0x40, -64), (0x3f, 63)] {
            assert_eq!(cross_axis(register), factor);
        }
        assert_eq!(turning(100, 5_120).corrected_gyro(5), [50, 7, 5_120]);
        assert_eq!(turning(100, 5_120).corrected_gyro(-5), [150, 7, 5_120]);
        for x in [i16::MIN, i16::MAX] {
            let gyro = turning(x, 20_000).corrected_gyro(5);
            assert_eq!(gyro, [x.into(), 7, 20_000]);
        }
    }

    #[test]
    fn an_empty_fifo_has_no_samples() {
        assert_eq!(all(&[]), []);
        assert_eq!(all(&[0x80, 0, 0x80, 0]), []);
        assert_eq!(all(&[0xff; 26]), []);
    }
}
