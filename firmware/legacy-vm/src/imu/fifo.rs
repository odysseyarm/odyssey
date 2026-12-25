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

    use super::{Sample, next_sample};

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
    fn an_empty_fifo_has_no_samples() {
        assert_eq!(all(&[]), []);
        assert_eq!(all(&[0x80, 0, 0x80, 0]), []);
        assert_eq!(all(&[0xff; 26]), []);
    }
}
