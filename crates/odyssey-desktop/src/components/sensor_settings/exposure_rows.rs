//! The exposure and gain rows of a screen group or a tracker.

use gpui::component::input::InputState;
use gpui::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use odyssey_protocol::pag7665::{Exposure, Gain};

use super::number_field::limited_row;
use super::tracker_exposure::ExposureGain;
use crate::theme::Palette;

const GAIN_MULTIPLIER_PER_STEP: u8 = 4;

fn exposure_issue() -> String {
    let (min, max) = Exposure::MICROS.into_inner();
    let step = Exposure::STEP_MICROS;
    format!("Enter {min} to {max} microseconds in steps of {step}.")
}

fn gain_issue() -> String {
    let (min, max) = Gain::RANGE.into_inner();
    format!("Enter a whole number from {min} to {max}.")
}

/// The exposure in microseconds as milliseconds, for display next to the field.
fn exposure_hint(raw: &str) -> String {
    let exposure_us: f64 = raw.trim().parse().unwrap_or(0.0);
    format!("{:.1} milliseconds", exposure_us / 1000.0)
}

/// The amplification a gain register value gives, for display next to the field.
fn gain_hint(raw: &str) -> String {
    let amplification = |gain| gain * GAIN_MULTIPLIER_PER_STEP;
    let (min, max) = Gain::RANGE.into_inner();
    match parse_gain(raw) {
        Some(gain) => format!("{min} to {max} ({}x)", amplification(gain.get())),
        None => format!(
            "{min} to {max} ({}x to {}x)",
            amplification(min),
            amplification(max)
        ),
    }
}

fn parse_exposure(raw: &str) -> Option<Exposure> {
    Exposure::from_exact_micros(raw.trim().parse().ok()?)
}

fn parse_gain(raw: &str) -> Option<Gain> {
    Gain::new(raw.trim().parse().ok()?)
}

/// The exposure and gain that were typed, or what is wrong with each of them.
pub(crate) fn parse_exposure_gain(
    exposure: &str,
    gain: &str,
) -> Result<ExposureGain, [Option<String>; 2]> {
    match (parse_exposure(exposure), parse_gain(gain)) {
        (Some(exposure), Some(gain)) => Ok(ExposureGain { exposure, gain }),
        (exposure, gain) => Err([
            exposure.is_none().then(exposure_issue),
            gain.is_none().then(gain_issue),
        ]),
    }
}

/// The two rows, with their units. Problems show once
/// `show_issues` is set, so an empty field isn't scolded before the user types.
pub(crate) fn exposure_rows(
    exposure: &Entity<InputState>,
    gain: &Entity<InputState>,
    show_issues: bool,
    read_only: bool,
    palette: &Palette,
    cx: &App,
) -> impl IntoElement {
    let (exposure_text, gain_text) = (
        exposure.read(cx).value().to_string(),
        gain.read(cx).value().to_string(),
    );
    let [exposure_issue, gain_issue] = parse_exposure_gain(&exposure_text, &gain_text)
        .err()
        .filter(|_| show_issues)
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(limited_row(
            "Exposure",
            exposure,
            Some(format!("microseconds ({})", exposure_hint(&exposure_text))),
            exposure_issue,
            read_only,
            palette,
        ))
        .child(limited_row(
            "Gain",
            gain,
            Some(gain_hint(&gain_text)),
            gain_issue,
            read_only,
            palette,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_hint_shows_milliseconds() {
        assert_eq!(exposure_hint("2000"), "2.0 milliseconds");
    }

    #[test]
    fn the_texts_name_what_the_sensor_takes() {
        assert_eq!(
            exposure_issue(),
            "Enter 100 to 12700 microseconds in steps of 100."
        );
        assert_eq!(gain_issue(), "Enter a whole number from 1 to 8.");
        assert_eq!(gain_hint(""), "1 to 8 (4x to 32x)");
        assert_eq!(gain_hint("3"), "1 to 8 (12x)");
    }

    #[test]
    fn whole_hundreds_of_microseconds_and_a_gain_of_one_to_eight_are_taken() {
        let values = |exposure, gain| {
            let typed = parse_exposure_gain(exposure, gain).unwrap();
            (typed.exposure.micros(), typed.gain.get())
        };
        assert_eq!(values("4000", "4"), (4000, 4));
        assert_eq!(values(" 12700 ", "8"), (12_700, 8));
        assert_eq!(
            parse_exposure_gain("4050", "4").err().unwrap()[0],
            Some(exposure_issue())
        );
        assert_eq!(
            parse_exposure_gain("12800", "4").err().unwrap()[0],
            Some(exposure_issue())
        );
        assert_eq!(
            parse_exposure_gain("4000", "0").err().unwrap()[1],
            Some(gain_issue())
        );
        assert_eq!(
            parse_exposure_gain("4000", "9").err().unwrap()[1],
            Some(gain_issue())
        );
        assert_eq!(
            parse_exposure_gain("", "").err().unwrap(),
            [Some(exposure_issue()), Some(gain_issue())]
        );
    }
}
