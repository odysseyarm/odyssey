//! The settings that a PAJ7025 tracks with. None of these types can hold one that makes the sensor
//! report nothing, or something else than it was set to.
//!
//! Since: Unreleased.

use core::ops::RangeInclusive;

use crate::register_value::register_value;

register_value! {
    /// Time between two frames, in steps of 100 ns. The shortest one gives 200 frames per second.
    ///
    /// Since: Unreleased.
    FramePeriod(u32) = 49_780..=0xf_ffff
}
register_value! {
    /// Area of the largest object that is reported.
    ///
    /// Since: Unreleased.
    LargestArea(u16) = 1..=0x3fff
}
register_value! {
    /// How many objects are reported.
    ///
    /// Since: Unreleased.
    ObjectCount(u8) = 1..=16
}
register_value! {
    /// The coordinate of an object at the far edge of the picture.
    ///
    /// Since: Unreleased.
    Resolution(u16) = 1..=4095
}

/// Everything that a user can set for one sensor.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Settings {
    /// Brightness threshold of the sensor's DSP.
    ///
    /// Since: Unreleased.
    pub brightness_threshold: u8,
    /// Noise threshold of the sensor's DSP.
    ///
    /// Since: Unreleased.
    pub noise_threshold: u8,
    /// The areas between which objects are reported.
    ///
    /// Since: Unreleased.
    pub areas: ObjectAreas,
    /// How many objects are reported.
    ///
    /// Since: Unreleased.
    pub object_count: ObjectCount,
    /// Operation mode of the sensor's DSP.
    ///
    /// Since: Unreleased.
    pub operation_mode: OperationMode,
    /// When and how long the sensor exposes.
    ///
    /// Since: Unreleased.
    pub timing: FrameTiming,
    /// Whether the sensor subtracts the previous frame, so that only what changes shows.
    ///
    /// Since: Unreleased.
    pub frame_subtraction: bool,
    /// Analog gain.
    ///
    /// Since: Unreleased.
    pub gain: Gain,
    /// Width of the grid that positions are reported on.
    ///
    /// Since: Unreleased.
    pub resolution_x: Resolution,
    /// Height of the grid that positions are reported on.
    ///
    /// Since: Unreleased.
    pub resolution_y: Resolution,
}

/// The areas between which objects are reported.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectAreas {
    smallest: u8,
    largest: LargestArea,
}

impl ObjectAreas {
    /// Returns `None` when the smallest area is above the largest one.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn new(smallest: u8, largest: LargestArea) -> Option<Self> {
        (u16::from(smallest) <= largest.get()).then_some(Self { smallest, largest })
    }

    /// Returns the area of the smallest object that is reported.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn smallest(self) -> u8 {
        self.smallest
    }

    /// Returns the area of the largest object that is reported.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn largest(self) -> LargestArea {
        self.largest
    }
}

/// A frame period, and an exposure time that fits in it.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameTiming {
    period: FramePeriod,
    exposure: u16,
}

impl FrameTiming {
    /// Part of the frame period in which the sensor can't expose, in steps of 100 ns.
    const READOUT: u32 = 27_000;

    /// Takes the exposure time in steps of 200 ns. Returns `None` when it isn't one of
    /// [`exposures`](Self::exposures).
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn new(period: FramePeriod, exposure: u16) -> Option<Self> {
        Self::exposures(period)
            .contains(&exposure)
            .then_some(Self { period, exposure })
    }

    /// Returns the exposure times that fit in a frame period, in steps of 200 ns.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn exposures(period: FramePeriod) -> RangeInclusive<u16> {
        let longest = (period.get() - Self::READOUT) / 2;
        100..=u16::try_from(longest).unwrap_or(u16::MAX)
    }

    /// Returns the time between two frames.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn period(self) -> FramePeriod {
        self.period
    }

    /// Returns the exposure time in steps of 200 ns.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn exposure(self) -> u16 {
        self.exposure
    }
}

/// Operation mode of the sensor's DSP.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OperationMode {
    /// The mode that trackers use.
    ///
    /// Since: Unreleased.
    Normal,
    /// The sensor's own object tracking.
    ///
    /// Since: Unreleased.
    Tracking,
}

impl OperationMode {
    /// Returns `None` for a register value that stands for no mode.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn from_register(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Normal),
            1 => Some(Self::Tracking),
            _ => None,
        }
    }

    /// Returns the register value.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn register(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Tracking => 1,
        }
    }
}

/// Analog gain, as the two registers that set it. 2x and 4x each have two pairs of values.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gain {
    global: u8,
    ggh: u8,
}

impl Gain {
    /// Steps of `B_global` until the gain has doubled.
    const STEPS: u8 = 16;

    /// Takes the values of the registers `B_global` and `B_ggh`. Returns `None` when the sensor
    /// has no gain for them.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn from_registers(global: u8, ggh: u8) -> Option<Self> {
        if global <= Self::STEPS && matches!(ggh, 0 | 2 | 3) {
            Some(Self { global, ggh })
        } else {
            None
        }
    }

    /// Returns the values of the registers `B_global` and `B_ggh`.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn registers(self) -> (u8, u8) {
        (self.global, self.ggh)
    }

    /// Returns how much the sensor amplifies, in 1/16.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn sixteenths(self) -> u8 {
        let coarse = match self.ggh {
            2 => 2,
            3 => 4,
            _ => 1,
        };
        coarse * (Self::STEPS + self.global)
    }

    /// Returns how much the sensor amplifies.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn factor(self) -> f32 {
        f32::from(self.sixteenths()) / 16.0
    }

    /// Returns every gain once, from the lowest to the highest.
    ///
    /// Since: Unreleased.
    pub fn all() -> impl Iterator<Item = Self> {
        [0, 2, 3]
            .into_iter()
            .flat_map(|ggh| (0..Self::STEPS).map(move |global| Self { global, ggh }))
            .chain([Self {
                global: Self::STEPS,
                ggh: 3,
            }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exposure_leaves_time_to_read_the_frame() {
        let period = |steps| FramePeriod::new(steps).unwrap();
        assert_eq!(FrameTiming::exposures(period(49_780)), 100..=11_390);
        assert_eq!(FrameTiming::exposures(period(0xf_ffff)), 100..=u16::MAX);
        assert!(FrameTiming::new(period(49_780), 11_390).is_some());
        assert_eq!(FrameTiming::new(period(49_780), 11_391), None);
        assert_eq!(FrameTiming::new(period(49_780), 99), None);
    }

    #[test]
    fn a_number_outside_of_its_range_is_refused() {
        assert_eq!(FramePeriod::new(49_779), None);
        assert_eq!(FramePeriod::new(0x10_0000), None);
        assert_eq!(ObjectCount::new(0), None);
        assert_eq!(ObjectCount::new(16).unwrap().get(), 16);
        assert_eq!(ObjectCount::new(17), None);
    }

    #[test]
    fn the_smallest_area_is_not_above_the_largest() {
        let largest = LargestArea::new(10).unwrap();
        assert!(ObjectAreas::new(10, largest).is_some());
        assert_eq!(ObjectAreas::new(11, largest), None);
    }

    #[test]
    fn the_gains_go_up_from_1_to_8() {
        let mut factors = Gain::all().map(Gain::factor);
        assert_eq!(factors.next(), Some(1.0));
        assert_eq!(factors.next(), Some(1.0625));
        assert_eq!(factors.last(), Some(8.0));
        assert!(Gain::all().is_sorted_by(|a, b| a.sixteenths() < b.sixteenths()));
        assert_eq!(Gain::all().count(), 49);
        for gain in Gain::all() {
            let (global, ggh) = gain.registers();
            assert_eq!(Gain::from_registers(global, ggh), Some(gain));
        }
    }

    #[test]
    fn registers_without_a_gain_are_refused() {
        for (global, ggh) in [(17, 0), (255, 3), (0, 1), (0, 4)] {
            assert_eq!(Gain::from_registers(global, ggh), None);
        }
        let sixteenths = |global, ggh| Gain::from_registers(global, ggh).unwrap().sixteenths();
        assert_eq!((sixteenths(16, 0), sixteenths(0, 2)), (32, 32));
        assert_eq!((sixteenths(16, 2), sixteenths(0, 3)), (64, 64));
    }
}
