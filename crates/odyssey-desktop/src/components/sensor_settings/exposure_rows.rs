//! Exposure and gain rows drawn like the tracker's camera settings, for the screen group editor.

use gpui::component::input::InputState;
use gpui::{App, Entity, IntoElement, ParentElement as _, Styled as _, div};
use odyssey_hub_server_interface::TrackingExposurePreset;

use super::number_field::number_row;
use super::pag_state::{
    PAG_EXPOSURE, PAG_GAIN, PAG_GAIN_RANGE, PAG_MAX_EXPOSURE_US, exposure_hint, gain_hint,
};
use crate::theme::Palette;

const EXPOSURE_STEP_US: u32 = 100;
const EXPOSURE_ISSUE: &str = "Enter 100 to 12,700 microseconds in steps of 100.";
const GAIN_ISSUE: &str = "Enter a whole number from 1 to 8.";

/// The exposure and gain a group can hold, or what is wrong with each typed value.
pub(crate) fn group_preset(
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
        .filter(|gain| PAG_GAIN_RANGE.contains(&u8::try_from(*gain).unwrap_or(0)));
    match (exposure_us, gain) {
        (Some(exposure_us), Some(gain)) => Ok(TrackingExposurePreset { exposure_us, gain }),
        _ => Err([
            exposure_us.is_none().then_some(EXPOSURE_ISSUE),
            gain.is_none().then_some(GAIN_ISSUE),
        ]),
    }
}

/// The two rows, with the unit hints the tracker settings show. Problems show once
/// `show_issues` is set, so an empty field isn't scolded before the user types.
pub(crate) fn exposure_rows(
    exposure: &Entity<InputState>,
    gain: &Entity<InputState>,
    show_issues: bool,
    palette: &Palette,
    cx: &App,
) -> impl IntoElement {
    let (exposure_text, gain_text) = (
        exposure.read(cx).value().to_string(),
        gain.read(cx).value().to_string(),
    );
    let [exposure_issue, gain_issue] = group_preset(&exposure_text, &gain_text)
        .err()
        .filter(|_| show_issues)
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(number_row(
            PAG_EXPOSURE,
            exposure,
            Some(format!("microseconds ({})", exposure_hint(&exposure_text))),
            exposure_issue.map(Into::into),
            palette,
        ))
        .child(number_row(
            PAG_GAIN,
            gain,
            Some(gain_hint(&gain_text)),
            gain_issue.map(Into::into),
            palette,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_takes_whole_hundreds_of_microseconds_and_gain_one_to_eight() {
        assert_eq!(
            group_preset("4000", "4"),
            Ok(TrackingExposurePreset {
                exposure_us: 4000,
                gain: 4
            })
        );
        assert_eq!(group_preset(" 12700 ", "8").unwrap().exposure_us, 12_700);
        assert_eq!(
            group_preset("4050", "4").err().unwrap()[0],
            Some(EXPOSURE_ISSUE)
        );
        assert_eq!(
            group_preset("12800", "4").err().unwrap()[0],
            Some(EXPOSURE_ISSUE)
        );
        assert_eq!(
            group_preset("4000", "0").err().unwrap()[1],
            Some(GAIN_ISSUE)
        );
        assert_eq!(
            group_preset("4000", "9").err().unwrap()[1],
            Some(GAIN_ISSUE)
        );
        assert_eq!(
            group_preset("", "").err().unwrap(),
            [Some(EXPOSURE_ISSUE), Some(GAIN_ISSUE)]
        );
    }
}
