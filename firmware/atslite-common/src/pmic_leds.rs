//! Status LED driven by the NPM1300's three LED outputs, one per RGB channel.

use core::sync::atomic::{AtomicU8, Ordering};

use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::{CriticalSectionRawMutex, NoopRawMutex};
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use npm1300_rs::NPM1300;
use npm1300_rs::leds::LedMode;

#[derive(Copy, Clone, Debug)]
pub enum LedIdx {
    Ch0,
    Ch1,
    Ch2,
}

/// What the status LED shows.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LedState {
    Off,
    TurningOff,
    TurningOn,
    Battery {
        level: BatteryLevel,
        ble_connected: bool,
    },
}

/// The steps of the battery that the status LED tells apart.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum BatteryLevel {
    Charging,
    Charged,
    Empty,
    Low,
    Medium,
    High,
}

impl BatteryLevel {
    /// Picks the level for `soc` in percent: charging wins, then 0 / ≤25 / ≤65 / above.
    /// `charged` is the charger's own full-charge flag and only matters while `charging`.
    pub(crate) fn new(charging: bool, charged: bool, soc: f32) -> Self {
        if charging && charged {
            Self::Charged
        } else if charging {
            Self::Charging
        } else if soc <= 0.0 {
            Self::Empty
        } else if soc <= 25.0 {
            Self::Low
        } else if soc <= 65.0 {
            Self::Medium
        } else {
            Self::High
        }
    }
}

/// Whether red, green and blue are on.
type Rgb = (bool, bool, bool);

const RGB_OFF: Rgb = (false, false, false);
const RGB_RED: Rgb = (true, false, false);
const RGB_GRN: Rgb = (false, true, false);
const RGB_BLU: Rgb = (false, false, true);
const RGB_YEL: Rgb = (true, true, false);

/// A color and how long it shows, in milliseconds.
type Frame = (Rgb, u64);

/// What a [`LedState`] repeats.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Cycle {
    first: Frame,
    /// `None` for a solid color. Its first frame is applied again and again.
    second: Option<Frame>,
}

impl Cycle {
    const fn solid(color: Rgb) -> Self {
        Self {
            first: (color, 250),
            second: None,
        }
    }

    const fn blink(first: Frame, second: Frame) -> Self {
        Self {
            first,
            second: Some(second),
        }
    }

    /// Returns the second frame if `second` is set and there is one.
    fn frame(self, second: bool) -> Frame {
        self.second.filter(|_| second).unwrap_or(self.first)
    }
}

impl LedState {
    fn cycle(self) -> Cycle {
        let quick = |color| Cycle::blink((color, 100), (RGB_OFF, 150));
        let slow = |color, pause| Cycle::blink((color, 1000), (pause, 4000));
        match self {
            Self::Off => Cycle::solid(RGB_OFF),
            Self::TurningOff => quick(RGB_RED),
            Self::TurningOn => quick(RGB_GRN),
            Self::Battery {
                level,
                ble_connected: false,
            } => match level {
                BatteryLevel::Charging => slow(RGB_RED, RGB_RED),
                BatteryLevel::Charged => Cycle::solid(RGB_GRN),
                BatteryLevel::Empty => Cycle::solid(RGB_RED),
                BatteryLevel::Low => slow(RGB_RED, RGB_OFF),
                BatteryLevel::Medium => slow(RGB_YEL, RGB_OFF),
                BatteryLevel::High => slow(RGB_GRN, RGB_OFF),
            },
            Self::Battery {
                level,
                ble_connected: true,
            } => match level {
                BatteryLevel::Charging => slow(RGB_BLU, RGB_RED),
                BatteryLevel::Charged => slow(RGB_BLU, RGB_GRN),
                BatteryLevel::Empty => slow(RGB_RED, RGB_RED),
                BatteryLevel::Low => slow(RGB_RED, RGB_BLU),
                BatteryLevel::Medium => slow(RGB_YEL, RGB_BLU),
                BatteryLevel::High => slow(RGB_GRN, RGB_BLU),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LedCmd {
    Set(LedState),
    SetSeamless(LedState),
}

/// The one status LED.
pub(crate) static PMIC_LEDS: PmicLedsHandle = PmicLedsHandle::new();

/// Tells the LED animator what to show. While somebody has a [`LedHold`], all others are ignored.
#[expect(
    missing_debug_implementations,
    reason = "the signal is an embassy type without Debug"
)]
pub struct PmicLedsHandle {
    /// Only the newest command counts, so nobody waits for the animator. It stops while the PMIC
    /// doesn't answer.
    command: Signal<CriticalSectionRawMutex, LedCmd>,
    holds: AtomicU8,
}

/// Keeps the LED on the state given to [`PmicLedsHandle::hold`] until it is dropped. After that,
/// the LED changes with the next command.
#[must_use]
#[expect(
    missing_debug_implementations,
    reason = "the signal is an embassy type without Debug"
)]
pub struct LedHold<'a>(&'a PmicLedsHandle);

impl Drop for LedHold<'_> {
    fn drop(&mut self) {
        self.0.holds.fetch_sub(1, Ordering::Relaxed);
    }
}

impl PmicLedsHandle {
    const fn new() -> Self {
        Self {
            command: Signal::new(),
            holds: AtomicU8::new(0),
        }
    }

    pub fn set_state(&self, s: LedState) {
        self.send(LedCmd::Set(s));
    }

    /// Like [`Self::set_state`], but keeps the current blink phase instead of restarting it.
    pub fn set_state_seamless(&self, s: LedState) {
        self.send(LedCmd::SetSeamless(s));
    }

    fn send(&self, command: LedCmd) {
        if self.holds.load(Ordering::Relaxed) == 0 {
            self.command.signal(command);
        }
    }

    /// Shows `s` whatever others set, for as long as the caller keeps the hold.
    pub fn hold(&self, s: LedState) -> LedHold<'_> {
        self.holds.fetch_add(1, Ordering::Relaxed);
        self.command.signal(LedCmd::Set(s));
        LedHold(self)
    }
}

/// Drives the PMIC LED outputs according to the current [`LedState`].
#[expect(
    missing_debug_implementations,
    reason = "fields are embassy or driver types without Debug"
)]
pub struct PmicLedAnimator<'a, I2c, Del>
where
    I2c: embedded_hal_async::i2c::I2c,
    Del: embedded_hal_async::delay::DelayNs,
{
    pmic: &'a Mutex<NoopRawMutex, NPM1300<I2c, Del>>,
    red: LedIdx,
    green: LedIdx,
    blue: LedIdx,
}

impl<'a, I2c, Del> PmicLedAnimator<'a, I2c, Del>
where
    I2c: embedded_hal_async::i2c::I2c,
    Del: embedded_hal_async::delay::DelayNs,
{
    pub async fn new(
        pmic: &'a Mutex<NoopRawMutex, NPM1300<I2c, Del>>,
        red: LedIdx,
        green: LedIdx,
        blue: LedIdx,
    ) -> Result<(Self, &'static PmicLedsHandle), npm1300_rs::NPM1300Error<I2c::Error>> {
        {
            let mut pmic = pmic.lock().await;
            pmic.configure_led0_mode(LedMode::Host).await?;
            pmic.configure_led1_mode(LedMode::Host).await?;
            pmic.configure_led2_mode(LedMode::Host).await?;
        }
        let mut me = Self {
            pmic,
            red,
            green,
            blue,
        };
        let _ = me.turn_rgb(false, false, false).await;
        Ok((me, &PMIC_LEDS))
    }

    pub async fn run(&mut self) -> ! {
        let mut cycle = LedState::Off.cycle();
        let mut second = false;
        let mut frame_start = Instant::now();

        self.apply_frame(cycle.frame(second)).await;

        loop {
            let (_, frame_ms) = cycle.frame(second);
            let frame_end = frame_start + Duration::from_millis(frame_ms);
            match select(Timer::at(frame_end), PMIC_LEDS.command.wait()).await {
                Either::First(()) => {
                    second = !second && cycle.second.is_some();
                    frame_start = Instant::now();
                }
                Either::Second(LedCmd::Set(state)) => {
                    cycle = state.cycle();
                    second = false;
                    frame_start = Instant::now();
                }
                Either::Second(LedCmd::SetSeamless(state)) => {
                    cycle = state.cycle();
                    second = second && cycle.second.is_some();
                }
            }
            self.apply_frame(cycle.frame(second)).await;
        }
    }

    async fn apply_frame(&mut self, ((r, g, b), _): Frame) {
        let _ = self.turn_rgb(r, g, b).await;
    }

    async fn turn_rgb(
        &mut self,
        r: bool,
        g: bool,
        b: bool,
    ) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>> {
        self.set_chan(self.red, r).await?;
        self.set_chan(self.green, g).await?;
        self.set_chan(self.blue, b).await?;
        Ok(())
    }

    async fn set_chan(
        &mut self,
        ch: LedIdx,
        on: bool,
    ) -> Result<(), npm1300_rs::NPM1300Error<I2c::Error>> {
        let mut pmic = self.pmic.lock().await;
        match (ch, on) {
            (LedIdx::Ch0, true) => pmic.enable_led0().await,
            (LedIdx::Ch0, false) => pmic.disable_led0().await,
            (LedIdx::Ch1, true) => pmic.enable_led1().await,
            (LedIdx::Ch1, false) => pmic.disable_led1().await,
            (LedIdx::Ch2, true) => pmic.enable_led2().await,
            (LedIdx::Ch2, false) => pmic.disable_led2().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: LedState = LedState::Battery {
        level: BatteryLevel::High,
        ble_connected: false,
    };

    #[test]
    fn every_state_has_its_colors_and_times() {
        const OFF: Rgb = (false, false, false);
        const RED: Rgb = (true, false, false);
        const GREEN: Rgb = (false, true, false);
        const BLUE: Rgb = (false, false, true);
        const YELLOW: Rgb = (true, true, false);
        let solid = |color| ((color, 250), None);
        let quick = |color| ((color, 100), Some((OFF, 150)));
        let slow = |color, pause| ((color, 1000), Some((pause, 4000)));
        let battery = |level, ble_connected| LedState::Battery {
            level,
            ble_connected,
        };
        for (state, (first, second)) in [
            (LedState::Off, solid(OFF)),
            (LedState::TurningOff, quick(RED)),
            (LedState::TurningOn, quick(GREEN)),
            (battery(BatteryLevel::Charging, false), slow(RED, RED)),
            (battery(BatteryLevel::Charging, true), slow(BLUE, RED)),
            (battery(BatteryLevel::Charged, false), solid(GREEN)),
            (battery(BatteryLevel::Charged, true), slow(BLUE, GREEN)),
            (battery(BatteryLevel::Empty, false), solid(RED)),
            (battery(BatteryLevel::Empty, true), slow(RED, RED)),
            (battery(BatteryLevel::Low, false), slow(RED, OFF)),
            (battery(BatteryLevel::Low, true), slow(RED, BLUE)),
            (battery(BatteryLevel::Medium, false), slow(YELLOW, OFF)),
            (battery(BatteryLevel::Medium, true), slow(YELLOW, BLUE)),
            (battery(BatteryLevel::High, false), slow(GREEN, OFF)),
            (battery(BatteryLevel::High, true), slow(GREEN, BLUE)),
        ] {
            assert_eq!(state.cycle(), Cycle { first, second }, "{state:?}");
        }
    }

    #[test]
    fn the_charger_decides_the_level_before_the_charge() {
        assert_eq!(BatteryLevel::new(true, true, 0.0), BatteryLevel::Charged);
        assert_eq!(
            BatteryLevel::new(true, false, 100.0),
            BatteryLevel::Charging
        );
        for (soc, level) in [
            (0.0, BatteryLevel::Empty),
            (0.5, BatteryLevel::Low),
            (25.0, BatteryLevel::Low),
            (65.0, BatteryLevel::Medium),
            (65.5, BatteryLevel::High),
        ] {
            assert_eq!(BatteryLevel::new(false, true, soc), level, "{soc} %");
        }
    }

    #[test]
    fn nothing_changes_the_light_before_the_last_hold_ends() {
        let leds = PmicLedsHandle::new();
        let set = || leds.set_state_seamless(HIGH);
        let turning_off = Some(LedCmd::Set(LedState::TurningOff));

        // The animator waits for the PMIC, and the light changes more than once.
        for _ in 0..10 {
            set();
        }
        let button = leds.hold(LedState::TurningOff);
        set();
        assert_eq!(leds.command.try_take(), turning_off);

        // The battery runs empty while the button turns the unit off, and then USB is plugged in.
        let empty_battery = leds.hold(LedState::TurningOff);
        assert_eq!(leds.command.try_take(), turning_off);
        drop(empty_battery);
        set();
        assert_eq!(leds.command.try_take(), None);

        drop(button);
        set();
        assert_eq!(leds.command.try_take(), Some(LedCmd::SetSeamless(HIGH)));
    }
}
