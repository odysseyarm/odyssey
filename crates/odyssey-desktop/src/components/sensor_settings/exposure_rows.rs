//! The exposure and gain rows of a screen group or a tracker.

use gpui::component::input::InputState;
use gpui::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use odyssey_protocol::pag7665::{Exposure, Gain};

use super::field_issue::{FieldIssue, parse, parse_in_steps};
use super::number_field::limited_row;
use super::tracker_exposure::ExposureGain;
use crate::theme::Palette;

const GAIN_MULTIPLIER_PER_STEP: u8 = 4;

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
        Ok(gain) => format!("{min} to {max} ({}x)", amplification(gain.get())),
        Err(_) => format!(
            "{min} to {max} ({}x to {}x)",
            amplification(min),
            amplification(max)
        ),
    }
}

fn parse_exposure(raw: &str) -> Result<Exposure, FieldIssue> {
    let (range, step) = (&Exposure::MICROS, &Exposure::STEP_MICROS);
    parse_in_steps("exposure", raw, range, step, Exposure::from_exact_micros)
}

fn parse_gain(raw: &str) -> Result<Gain, FieldIssue> {
    parse("gain", raw, &Gain::RANGE, Gain::new)
}

/// The exposure and gain that were typed, or what is wrong with each of them.
pub(crate) fn parse_exposure_gain(
    exposure: &str,
    gain: &str,
) -> Result<ExposureGain, [Option<String>; 2]> {
    match (parse_exposure(exposure), parse_gain(gain)) {
        (Ok(exposure), Ok(gain)) => Ok(ExposureGain { exposure, gain }),
        (exposure, gain) => {
            Err([exposure.err(), gain.err()].map(|issue| issue.map(|issue| issue.message)))
        }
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
    fn the_gain_hint_shows_the_amplification() {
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
    }

    #[test]
    fn each_field_says_which_numbers_it_takes() {
        let issues = |exposure, gain| parse_exposure_gain(exposure, gain).err().unwrap();
        for exposure in ["0", "4050", "12800"] {
            let expected = "Enter a number from 100 to 12700 in steps of 100.";
            assert_eq!(issues(exposure, "4"), [Some(expected.into()), None]);
        }
        for gain in ["0", "9"] {
            let expected = "Enter a number from 1 to 8.";
            assert_eq!(issues("4000", gain), [None, Some(expected.into())]);
        }
        let empty = || Some("Enter a value.".to_owned());
        assert_eq!(issues("", ""), [empty(), empty()]);
    }
}
