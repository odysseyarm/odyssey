//! The exposure and gain rows of a screen group or a tracker.

use gpui::component::input::InputState;
use gpui::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use odyssey_hub_server_interface::TrackingExposurePreset;
use odyssey_protocol::pag7665::GAINS;

use super::number_field::limited_row;
use super::tracker_exposure::PAG_MAX_EXPOSURE_US;
use crate::theme::Palette;

const EXPOSURE_STEP_US: u32 = 100;
const EXPOSURE_ISSUE: &str = "Enter 100 to 12,700 microseconds in steps of 100.";
const GAIN_MULTIPLIER_PER_STEP: u8 = 4;
const GAIN_ISSUE: &str = "Enter a whole number from 1 to 8.";

/// The exposure in microseconds as milliseconds, for display next to the field.
fn exposure_hint(raw: &str) -> String {
    let exposure_us: f64 = raw.trim().parse().unwrap_or(0.0);
    format!("{:.1} milliseconds", exposure_us / 1000.0)
}

/// The amplification a gain register value gives, for display next to the field.
fn gain_hint(raw: &str) -> String {
    match raw.trim().parse::<u8>() {
        Ok(value) if GAINS.contains(&value) => {
            format!("1 to 8 ({}x)", value * GAIN_MULTIPLIER_PER_STEP)
        }
        _ => "1 to 8 (4x to 32x)".into(),
    }
}

/// The exposure and gain a group can hold, or what is wrong with each typed value.
pub(crate) fn exposure_preset(
    exposure: &str,
    gain: &str,
) -> Result<TrackingExposurePreset, [Option<&'static str>; 2]> {
    let exposure_us = exposure.trim().parse::<u32>().ok().filter(|us| {
        (EXPOSURE_STEP_US..=u32::from(PAG_MAX_EXPOSURE_US)).contains(us)
            && us.is_multiple_of(EXPOSURE_STEP_US)
    });
    let gain = gain
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|gain| GAINS.contains(&u8::try_from(*gain).unwrap_or(0)));
    match (exposure_us, gain) {
        (Some(exposure_us), Some(gain)) => Ok(TrackingExposurePreset { exposure_us, gain }),
        _ => Err([
            exposure_us.is_none().then_some(EXPOSURE_ISSUE),
            gain.is_none().then_some(GAIN_ISSUE),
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
    let [exposure_issue, gain_issue] = exposure_preset(&exposure_text, &gain_text)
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
            exposure_issue.map(Into::into),
            read_only,
            palette,
        ))
        .child(limited_row(
            "Gain",
            gain,
            Some(gain_hint(&gain_text)),
            gain_issue.map(Into::into),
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
    fn a_group_takes_whole_hundreds_of_microseconds_and_gain_one_to_eight() {
        assert_eq!(
            exposure_preset("4000", "4"),
            Ok(TrackingExposurePreset {
                exposure_us: 4000,
                gain: 4
            })
        );
        assert_eq!(exposure_preset(" 12700 ", "8").unwrap().exposure_us, 12_700);
        assert_eq!(
            exposure_preset("4050", "4").err().unwrap()[0],
            Some(EXPOSURE_ISSUE)
        );
        assert_eq!(
            exposure_preset("12800", "4").err().unwrap()[0],
            Some(EXPOSURE_ISSUE)
        );
        assert_eq!(
            exposure_preset("4000", "0").err().unwrap()[1],
            Some(GAIN_ISSUE)
        );
        assert_eq!(
            exposure_preset("4000", "9").err().unwrap()[1],
            Some(GAIN_ISSUE)
        );
        assert_eq!(
            exposure_preset("", "").err().unwrap(),
            [Some(EXPOSURE_ISSUE), Some(GAIN_ISSUE)]
        );
    }
}
