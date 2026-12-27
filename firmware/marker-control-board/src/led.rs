//! The status LED: its colours, and the pattern that shows the output and the pairing window.

use odyssey_protocol::marker_control::{Mode, OutputState};

/// Status LED colour.
///
/// The RGB LED is common-anode to V3 behind low-side N-FETs, driven from PCAL6408A P5 (red),
/// P6 (green), P7 (blue). Schematic 117-27606 rev B sheet 3. The expander has no PWM, so colours
/// are on/off mixes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Led {
    Off,
    Green,
    Blue,
    Yellow,
    Red,
    White,
}

impl Led {
    /// What the LED shows, and when that changes next.
    pub fn status(output: &OutputState, pairing: bool, now: u64) -> (Self, Option<u64>) {
        if pairing {
            return Self::Blue.blink(now);
        }
        if output.mode() != Mode::Auto {
            return (Self::manual(output.on()), None);
        }
        let phase = now % 3000;
        let pulse = phase < 50;
        let next = now - phase + if pulse { 50 } else { 3000 };
        let led = if output.on() == pulse {
            Self::Off
        } else {
            Self::Green
        };
        (led, Some(next))
    }

    pub const fn manual(on: bool) -> Self {
        if on { Self::Green } else { Self::Yellow }
    }

    pub fn blink(self, now: u64) -> (Self, Option<u64>) {
        let phase = now % 1000;
        if phase < 500 {
            (self, Some(now - phase + 500))
        } else {
            (Self::Off, Some(now - phase + 1000))
        }
    }

    pub const fn bits(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Green => 0x40,
            Self::Blue => 0x80,
            Self::Yellow => 0x60,
            Self::Red => 0x20,
            Self::White => 0xE0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_inverts_the_heartbeat_while_demand_is_active() {
        let mut state = OutputState::default();
        assert_eq!(Led::status(&state, false, 49), (Led::Green, Some(50)));
        assert_eq!(Led::status(&state, false, 50), (Led::Off, Some(3000)));
        state.write_demand(&[1], 100).unwrap();
        assert_eq!(Led::status(&state, false, 2999), (Led::Green, Some(3000)));
        assert_eq!(Led::status(&state, false, 3000), (Led::Off, Some(3050)));
        state.click();
        assert_eq!(Led::status(&state, false, 3000), (Led::Green, None));
        state.click();
        assert_eq!(Led::status(&state, false, 3000), (Led::Yellow, None));
        assert_eq!(Led::status(&state, true, 3000), (Led::Blue, Some(3500)));
        assert_eq!(Led::status(&state, true, 3500), (Led::Off, Some(4000)));
    }
}
