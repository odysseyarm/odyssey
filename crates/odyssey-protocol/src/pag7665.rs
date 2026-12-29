//! Registers of the PAG7665QN that hosts and firmware both read or write, and types that hold only
//! values that it tracks with.
//!
//! They are in bank 0 of [`Port::Nf`](crate::Port::Nf), where the sensor uses them. The values a
//! tracker starts with are in [`defaults::pag7665`](crate::defaults::pag7665).
//!
//! Since: Unreleased.

use core::ops::RangeInclusive;

use crate::register_value::{NumericSetting, register_value};

/// Exposure time and LED mode. See [`Exposure`].
///
/// Since: Unreleased.
pub const EXPOSURE_REGISTER: u8 = 0x67;
/// Analog gain. See [`Gain`].
///
/// Since: Unreleased.
pub const GAIN_REGISTER: u8 = 0x68;
/// Frames per second. See [`FrameRate`].
///
/// Since: Unreleased.
pub const FRAME_RATE_REGISTER: u8 = 0x13;
/// Light threshold.
///
/// Since: Unreleased.
pub const LIGHT_THRESHOLD_REGISTER: u8 = 0x6d;
/// Area of the smallest object that is reported, low byte first.
///
/// Since: Unreleased.
pub const AREA_MIN_REGISTERS: [u8; 2] = [0x6e, 0x6f];
/// Area of the largest object that is reported, low byte first.
///
/// Since: Unreleased.
pub const AREA_MAX_REGISTERS: [u8; 2] = [0x70, 0x71];

/// Bank of [`Port::Wf`](crate::Port::Wf) where [`EXPOSURE_REGISTER`] and [`GAIN_REGISTER`] read
/// back what the user configured. Auto exposure moves the ones that the sensor uses.
///
/// Since: Unreleased.
pub const CONFIGURED_BANK: u8 = 0xff;

register_value! {
    /// Frames per second. The sensor stops at 0.
    ///
    /// Since: Unreleased.
    FrameRate(u8) = 1..=u8::MAX
}
register_value! {
    /// Analog gain. The sensor amplifies by four times the value.
    ///
    /// Since: Unreleased.
    Gain(u8) = 1..=8
}
register_value! {
    /// Area of the largest object that is reported. The sensor reports none at 0.
    ///
    /// Since: Unreleased.
    LargestArea(u16) = 1..=u16::MAX
}

/// The areas between which objects are reported.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectAreas {
    smallest: u16,
    largest: LargestArea,
}

impl ObjectAreas {
    /// Returns `None` when the smallest area is above the largest one.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn new(smallest: u16, largest: LargestArea) -> Option<Self> {
        if smallest <= largest.get() {
            Some(Self { smallest, largest })
        } else {
            None
        }
    }

    /// Returns the area of the smallest object that is reported.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn smallest(self) -> u16 {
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

/// Lower and upper bound of one ratio that the sensor tells circles by, in 1/32.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CircleRatio {
    min: u8,
    max: u8,
}

impl CircleRatio {
    /// Returns `None` when the lower bound is above the upper one.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn new(min: u8, max: u8) -> Option<Self> {
        if min <= max {
            Some(Self { min, max })
        } else {
            None
        }
    }

    /// Returns the lower bound.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn min(self) -> u8 {
        self.min
    }

    /// Returns the upper bound.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn max(self) -> u8 {
        self.max
    }
}

const LED_ALWAYS_ON: u8 = 0x80;

/// An exposure time as [`EXPOSURE_REGISTER`] holds it, in steps of 100 µs up to 12.7 ms.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Exposure(u8);

impl Exposure {
    /// Microseconds of one step.
    ///
    /// Since: Unreleased.
    pub const STEP_MICROS: u16 = 100;
    /// The times that a user can set, in microseconds.
    ///
    /// Since: Unreleased.
    pub const MICROS: RangeInclusive<u16> = Self::STEP_MICROS * *Self::STEPS.start() as u16
        ..=Self::STEP_MICROS * *Self::STEPS.end() as u16;
    /// The numbers of steps that a user can set. The register has 7 bits for them.
    pub(crate) const STEPS: RangeInclusive<u8> = 1..=!LED_ALWAYS_ON;

    /// Takes a time in steps of 100 µs, and ignores bit 7.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn from_steps(steps: u8) -> Self {
        Self(steps & !LED_ALWAYS_ON)
    }

    /// Takes the time from a register value, and ignores the LED mode in bit 7.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn from_register(value: u8) -> Self {
        Self::from_steps(value)
    }

    /// Returns `None` for a time that isn't one of [`MICROS`](Self::MICROS), or not a whole number
    /// of steps.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn from_exact_micros(micros: u16) -> Option<Self> {
        (Self::MICROS.contains(&micros) && micros.is_multiple_of(Self::STEP_MICROS))
            .then(|| Self::from_micros(micros))
    }

    /// Takes the closest time that is not longer, from 100 µs to 12.7 ms.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn from_micros(micros: u16) -> Self {
        let micros = micros.clamp(*Self::MICROS.start(), *Self::MICROS.end());
        Self((micros / Self::STEP_MICROS) as u8)
    }

    /// Returns the time in steps of 100 µs. The sensor exposes for 10 steps when this is 0.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn steps(self) -> u8 {
        self.0
    }

    /// Returns the time that the sensor exposes for, in microseconds.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn micros(self) -> u16 {
        match self.0 {
            0 => 1000,
            steps => steps as u16 * Self::STEP_MICROS,
        }
    }

    /// Returns the register value, with the LEDs always on.
    ///
    /// Without that bit the sensor subtracts frames from each other, and the markers, which are
    /// always lit, only show while the tracker moves.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub const fn register(self) -> u8 {
        LED_ALWAYS_ON | self.0
    }
}

impl NumericSetting for Exposure {
    /// Microseconds.
    type Number = u16;

    const RANGE: RangeInclusive<u16> = Self::MICROS;
    const STEP: Option<u16> = Some(Self::STEP_MICROS);

    fn from_number(number: u16) -> Option<Self> {
        Self::from_exact_micros(number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_register_value_gives_the_time_the_sensor_exposes() {
        for (value, steps, micros) in [
            (0x00, 0, 1000),
            (0x80, 0, 1000),
            (0x81, 1, 100),
            (0x0a, 10, 1000),
            (0xff, 127, 12_700),
        ] {
            let exposure = Exposure::from_register(value);
            assert_eq!((exposure.steps(), exposure.micros()), (steps, micros));
            assert_eq!(exposure.register(), value | 0x80);
        }
    }

    #[test]
    fn a_time_the_sensor_has_no_step_for_becomes_the_closest_shorter_one() {
        for (micros, register) in [
            (0, 0x81),
            (100, 0x81),
            (4099, 0xa8),
            (12_700, 0xff),
            (u16::MAX, 0xff),
        ] {
            assert_eq!(Exposure::from_micros(micros).register(), register);
        }
    }

    #[test]
    fn a_time_that_the_sensor_would_change_is_refused() {
        for micros in [100, 4000, 12_700] {
            let exposure = Exposure::from_exact_micros(micros).unwrap();
            assert_eq!(exposure.micros(), micros);
        }
        for micros in [0, 99, 150, 12_701, 12_800, u16::MAX] {
            assert_eq!(Exposure::from_exact_micros(micros), None);
        }
    }

    #[test]
    fn a_tracking_exposure_has_the_same_limits() {
        for (exposure, gain, valid) in [
            (1, 1, true),
            (127, 8, true),
            (0, 1, false),
            (128, 1, false),
            (1, 0, false),
            (1, 9, false),
        ] {
            let tracking = crate::v1::TrackingExposure { exposure, gain };
            assert_eq!(tracking.is_valid(), valid, "{tracking:?}");
        }
        assert_eq!(Exposure::MICROS, 100..=12_700);
    }

    #[test]
    fn values_that_stop_the_sensor_are_refused() {
        assert_eq!(FrameRate::new(0), None);
        assert_eq!((Gain::new(0), Gain::new(9)), (None, None));
        assert_eq!(Gain::new(8).unwrap().get(), 8);
        assert_eq!(LargestArea::new(0), None);
        let largest = LargestArea::new(500).unwrap();
        assert!(ObjectAreas::new(500, largest).is_some());
        assert_eq!(ObjectAreas::new(501, largest), None);
        assert!(CircleRatio::new(26, 26).is_some());
        assert_eq!(CircleRatio::new(27, 26), None);
    }
}
