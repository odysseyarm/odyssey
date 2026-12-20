//! Marker output state: the mode (auto, on or off), the lease that host demand writes hold in
//! auto mode, and the status LED pattern.

use odyssey_protocol::marker_control::{LEASE_MILLIS, Mode, WriteError, parse_demand};

#[derive(Debug, Default)]
pub struct OutputState {
    mode: Mode,
    deadline: Option<u64>,
}

impl OutputState {
    pub const fn new() -> Self {
        Self {
            mode: Mode::Auto,
            deadline: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn deadline(&self) -> Option<u64> {
        self.deadline
    }

    pub fn expire(&mut self, now: u64) {
        if self.deadline.is_some_and(|deadline| now >= deadline) {
            self.deadline = None;
        }
    }

    pub fn on(&self) -> bool {
        self.mode == Mode::On || (self.mode == Mode::Auto && self.deadline.is_some())
    }

    /// Updates demand and lease deadline from a protocol value.
    ///
    /// # Errors
    /// Returns `WriteError` when `data` is not a valid demand value.
    pub fn write_demand(&mut self, data: &[u8], now: u64) -> Result<(), WriteError> {
        let active = parse_demand(data)?;
        self.deadline = if active && self.mode == Mode::Auto {
            Some(now.saturating_add(LEASE_MILLIS))
        } else {
            None
        };
        Ok(())
    }

    /// Updates mode from a protocol value.
    ///
    /// # Errors
    /// Returns `WriteError` when `data` is not a valid mode value.
    pub fn write_mode(&mut self, data: &[u8]) -> Result<(), WriteError> {
        self.set_mode(Mode::parse(data)?);
        Ok(())
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.deadline = None;
            self.mode = mode;
        }
    }

    /// Cycles the mode Auto → On → Off → Auto, as a short button click does.
    pub fn click(&mut self) {
        self.set_mode(match self.mode {
            Mode::Auto => Mode::On,
            Mode::On => Mode::Off,
            Mode::Off => Mode::Auto,
        });
    }

    pub fn disconnect(&mut self) {
        self.deadline = None;
    }

    pub fn led(&self, pairing: bool, now: u64) -> (Led, Option<u64>) {
        if pairing {
            return Led::Blue.blink(now);
        }
        if self.mode != Mode::Auto {
            return (Led::manual(self.on()), None);
        }
        let phase = now % 3000;
        let pulse = phase < 50;
        let next = now - phase + if pulse { 50 } else { 3000 };
        let led = if self.on() == pulse {
            Led::Off
        } else {
            Led::Green
        };
        (led, Some(next))
    }
}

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
        assert_eq!(state.led(false, 49), (Led::Green, Some(50)));
        assert_eq!(state.led(false, 50), (Led::Off, Some(3000)));
        state.write_demand(&[1], 100).unwrap();
        assert_eq!(state.led(false, 2999), (Led::Green, Some(3000)));
        assert_eq!(state.led(false, 3000), (Led::Off, Some(3050)));
        state.click();
        assert_eq!(state.led(false, 3000), (Led::Green, None));
        state.click();
        assert_eq!(state.led(false, 3000), (Led::Yellow, None));
        assert_eq!(state.led(true, 3000), (Led::Blue, Some(3500)));
        assert_eq!(state.led(true, 3500), (Led::Off, Some(4000)));
    }

    #[test]
    fn automatic_lease_renew_clear_and_exact_expiry() {
        let mut state = OutputState::default();
        assert_eq!(state.mode(), Mode::Auto);
        assert!(!state.on());
        state.write_demand(&[1], 100).unwrap();
        assert!(state.on());
        state.expire(6099);
        assert!(state.on());
        state.write_demand(&[1], 6100).unwrap();
        assert_eq!(state.deadline(), Some(12100));
        state.expire(12100);
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
        state.write_demand(&[1], 13000).unwrap();
        state.write_demand(&[0], 13001).unwrap();
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
    }

    #[test]
    fn manual_modes_override_and_never_revive_stale_demand() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 0).unwrap();
        state.click();
        assert_eq!(state.mode(), Mode::On);
        assert_eq!(state.deadline(), None);
        state.expire(9000);
        assert!(state.on());
        state.click();
        assert_eq!(state.mode(), Mode::Off);
        state.write_demand(&[1], 10000).unwrap();
        assert!(!state.on());
        state.click();
        assert_eq!(state.mode(), Mode::Auto);
        assert!(!state.on());
        state.write_demand(&[1], 11000).unwrap();
        state.write_mode(&[1]).unwrap();
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
        state.write_mode(&[2]).unwrap();
        state.disconnect();
        assert!(state.on());
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
    }

    #[test]
    fn disconnect_clears_lease_until_fresh_demand() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 0).unwrap();
        state.disconnect();
        assert!(!state.on());
        assert_eq!(state.deadline(), None);
        state.write_mode(&[0]).unwrap();
        assert!(!state.on());
        state.write_demand(&[1], 5).unwrap();
        assert!(state.on());
    }

    #[test]
    fn invalid_writes_leave_mode_and_lease_unchanged() {
        let mut state = OutputState::new();
        state.write_demand(&[1], 100).unwrap();
        for bytes in [&[][..], &[0, 1], &[2], &[255]] {
            assert!(state.write_demand(bytes, 200).is_err());
            assert_eq!(state.deadline(), Some(6100));
            assert!(state.on());
        }
        for bytes in [&[][..], &[0, 1], &[3], &[255]] {
            assert!(state.write_mode(bytes).is_err());
            assert_eq!(state.mode(), Mode::Auto);
            assert_eq!(state.deadline(), Some(6100));
        }
    }
}
