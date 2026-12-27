//! Registers of the PAG7665QN that hosts and firmware both read or write, the values it tracks with,
//! and the format of its exposure register.
//!
//! They are in bank 0 of [`Port::Nf`](crate::Port::Nf), where the sensor uses them. The values a
//! tracker starts with are in [`defaults::pag7665`](crate::defaults::pag7665).
//!
//! Since: Unreleased.

use core::ops::RangeInclusive;

/// Exposure time and LED mode. See [`Exposure`].
///
/// Since: Unreleased.
pub const EXPOSURE_REGISTER: u8 = 0x67;
/// Analog gain, 1 to 8. The sensor amplifies by four times the value.
///
/// Since: Unreleased.
pub const GAIN_REGISTER: u8 = 0x68;
/// Frames per second.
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

/// Values of [`FRAME_RATE_REGISTER`]. The sensor stops at 0.
///
/// Since: Unreleased.
pub const FRAME_RATES: RangeInclusive<u8> = 1..=u8::MAX;
/// Values of [`GAIN_REGISTER`].
///
/// Since: Unreleased.
pub const GAINS: RangeInclusive<u8> = 1..=8;
/// Values of [`AREA_MAX_REGISTERS`]. The sensor reports no object when it is 0, or when it is below
/// the area of the smallest object.
///
/// Since: Unreleased.
pub const LARGEST_AREAS: RangeInclusive<u16> = 1..=u16::MAX;

/// Bank of [`Port::Wf`](crate::Port::Wf) where [`EXPOSURE_REGISTER`] and [`GAIN_REGISTER`] read
/// back what the user configured. Auto exposure moves the ones that the sensor uses.
///
/// Since: Unreleased.
pub const CONFIGURED_BANK: u8 = 0xff;

const LED_ALWAYS_ON: u8 = 0x80;

/// An exposure time as [`EXPOSURE_REGISTER`] holds it, in steps of 100 µs up to 12.7 ms.
///
/// Since: Unreleased.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Exposure(u8);

impl Exposure {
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

    /// Takes the closest time that is not longer, from 100 µs to 12.7 ms.
    ///
    /// Since: Unreleased.
    #[must_use]
    pub fn from_micros(micros: u16) -> Self {
        Self((micros / 100).clamp(1, 127) as u8)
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
            steps => steps as u16 * 100,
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
}
