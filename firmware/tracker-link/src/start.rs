//! Whether a tracker that has just started stays off.
//!
//! The processor also starts when it shouldn't do anything: the cable supplies a tracker that is
//! off, and a tracker that is turned off with the cable in can only reset.

/// What the board knows when it starts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Boot {
    /// Somebody turned the tracker off, or a host did, and the cable kept it from losing power.
    pub turned_off: bool,
    /// The reset pin started it, which only a test rig does.
    pub reset_pin: bool,
    /// The cable woke it.
    pub woken_by_usb: bool,
    /// It has no reset reason, so it had no power before.
    pub powered_up: bool,
    /// The cable is in.
    pub usb_power: bool,
}

/// What a tracker does after it started.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Start {
    /// It turns on: the button started it, or it restarted while it was on.
    On,
    /// It stays off until the button is pressed.
    StaysOff,
    /// Only the cable started it. It turns on if a computer is at the other end. A charger alone
    /// leaves it off.
    ForComputer,
}

impl Start {
    /// Somebody who turned the tracker off wins over the cable, and the reset pin over everything
    /// but that.
    pub const fn new(boot: Boot) -> Self {
        let Boot {
            turned_off,
            reset_pin,
            woken_by_usb,
            powered_up,
            usb_power,
        } = boot;
        if turned_off {
            Self::StaysOff
        } else if !reset_pin && (woken_by_usb || (powered_up && usb_power)) {
            Self::ForComputer
        } else {
            Self::On
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::{Boot, Start};

    const NOTHING: Boot = Boot {
        turned_off: false,
        reset_pin: false,
        woken_by_usb: false,
        powered_up: false,
        usb_power: false,
    };

    #[test]
    fn the_button_turns_it_on() {
        let boot = Boot {
            powered_up: true,
            ..NOTHING
        };
        assert_eq!(Start::new(boot), Start::On);
    }

    #[test]
    fn a_restart_while_it_is_on_turns_it_on_again_also_on_the_cable() {
        for usb_power in [false, true] {
            assert_eq!(
                Start::new(Boot {
                    usb_power,
                    ..NOTHING
                }),
                Start::On
            );
        }
    }

    #[test]
    fn the_cable_turns_it_on_only_for_a_computer() {
        let supplied = Boot {
            powered_up: true,
            usb_power: true,
            ..NOTHING
        };
        assert_eq!(Start::new(supplied), Start::ForComputer);
        // The cable can be out again by now.
        for usb_power in [false, true] {
            let woken = Boot {
                woken_by_usb: true,
                usb_power,
                ..NOTHING
            };
            assert_eq!(Start::new(woken), Start::ForComputer);
        }
    }

    #[test]
    fn a_test_rig_turns_it_on_with_the_reset_pin() {
        let boot = Boot {
            reset_pin: true,
            woken_by_usb: true,
            usb_power: true,
            ..NOTHING
        };
        assert_eq!(Start::new(boot), Start::On);
    }

    proptest! {
        #[test]
        fn a_tracker_that_somebody_turned_off_waits_for_the_button(
            reset_pin: bool, woken_by_usb: bool, powered_up: bool, usb_power: bool,
        ) {
            let boot = Boot { turned_off: true, reset_pin, woken_by_usb, powered_up, usb_power };
            prop_assert_eq!(Start::new(boot), Start::StaysOff);
        }

        /// Otherwise a tracker that is off would turn on at a charger.
        #[test]
        fn nothing_but_the_cable_makes_it_look_for_a_computer(
            reset_pin: bool, powered_up: bool,
        ) {
            let boot = Boot { reset_pin, powered_up, ..NOTHING };
            prop_assert_eq!(Start::new(boot), Start::On);
        }
    }
}
