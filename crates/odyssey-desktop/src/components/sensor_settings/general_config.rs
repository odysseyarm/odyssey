//! The device's general config: what counts as a shot.

use odyssey_hub_server::{HubDevice, ImpactSetting};
use odyssey_protocol::v1::{ShotDetectionMode, ShotDetectionModes};

use super::field_issue::{FieldChecker, FieldIssue};

// Field names are shared between the parser and the form so an issue can be
// routed back to the input that produced it.
pub(super) const IMPACT_THRESHOLD_FIELD: &str = "Impact threshold";
// The name that Mantis uses for it.
pub(super) const SUPPRESS_FIELD: &str = "Shot detection delay";

/// When a shot counts by the threshold. Both take every number of their type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Threshold {
    impact_threshold: u8,
    suppress_ms: u8,
}

/// What to write to the device's general config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GeneralValues {
    /// `None` when there is nothing to choose, or nobody knows what the tracker has.
    shot_detection: Option<ShotDetectionMode>,
    /// `None` when the tracker doesn't use them. Whatever is in the disabled fields must not block
    /// a save.
    threshold: Option<Threshold>,
}

/// Whether the threshold fields have an effect. They do on a tracker that wasn't read.
pub(super) fn uses_threshold(shot_detection: Option<&ShotDetectionModes>) -> bool {
    shot_detection.is_none_or(|modes| modes.selected == ShotDetectionMode::Threshold)
}

pub(super) fn general_parse(
    shot_detection: Option<&ShotDetectionModes>,
    impact_threshold: &str,
    suppress_ms: &str,
) -> Result<GeneralValues, Vec<FieldIssue>> {
    let threshold = if uses_threshold(shot_detection) {
        Some(threshold_parse(impact_threshold, suppress_ms)?)
    } else {
        None
    };
    Ok(GeneralValues {
        shot_detection: shot_detection
            .filter(|modes| modes.available.len() > 1)
            .map(|modes| modes.selected),
        threshold,
    })
}

fn threshold_parse(
    impact_threshold: &str,
    suppress_ms: &str,
) -> Result<Threshold, Vec<FieldIssue>> {
    let mut check = FieldChecker::default();
    let impact_threshold = check.byte(IMPACT_THRESHOLD_FIELD, impact_threshold);
    let suppress_ms = check.byte(SUPPRESS_FIELD, suppress_ms);

    let (Some(impact_threshold), Some(suppress_ms)) = (impact_threshold, suppress_ms) else {
        return Err(check.into_issues());
    };
    Ok(Threshold {
        impact_threshold,
        suppress_ms,
    })
}

/// Writes the general config.
pub(super) async fn write_general_config(
    device: &HubDevice,
    values: GeneralValues,
) -> eros::Result<()> {
    if let Some(threshold) = values.threshold {
        device
            .set_impact_setting(ImpactSetting::Threshold, threshold.impact_threshold)
            .await?;
        device
            .set_impact_setting(ImpactSetting::SuppressMs, threshold.suppress_ms)
            .await?;
    }
    if let Some(mode) = values.shot_detection {
        device.set_shot_detection_mode(mode).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sensor_settings::field_issue::test_support::{issues, ok};

    /// The modes of a tracker that has the threshold and `other`.
    fn choice(selected: ShotDetectionMode, other: ShotDetectionMode) -> ShotDetectionModes {
        let available = [ShotDetectionMode::Threshold, other];
        ShotDetectionModes::from_saved(Some(selected.code()), available)
    }

    fn only_threshold() -> ShotDetectionModes {
        ShotDetectionModes::from_saved(None, [ShotDetectionMode::Threshold])
    }

    #[test]
    fn general_collects_every_issue() {
        let threshold = choice(ShotDetectionMode::Threshold, ShotDetectionMode::Smart);
        for shot_detection in [None, Some(only_threshold()), Some(threshold)] {
            let found = issues(general_parse(shot_detection.as_ref(), "300", ""));
            assert_eq!(
                found.iter().map(|issue| issue.field).collect::<Vec<_>>(),
                [IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD],
                "{shot_detection:?}"
            );
        }
    }

    #[test]
    fn a_choice_is_written_only_where_there_is_one_and_the_threshold_only_where_it_counts() {
        const SMART: ShotDetectionMode = ShotDetectionMode::Smart;
        const LATER: ShotDetectionMode = ShotDetectionMode::Unknown(2);
        let threshold = Some(Threshold {
            impact_threshold: 40,
            suppress_ms: 25,
        });
        for (read, shot_detection, threshold) in [
            (None, None, threshold),
            (Some(only_threshold()), None, threshold),
            (
                Some(choice(ShotDetectionMode::Threshold, SMART)),
                Some(ShotDetectionMode::Threshold),
                threshold,
            ),
            (Some(choice(SMART, SMART)), Some(SMART), None),
            // What a newer app chose stays.
            (Some(choice(LATER, LATER)), Some(LATER), None),
        ] {
            let expected = GeneralValues {
                shot_detection,
                threshold,
            };
            let parsed = ok(general_parse(read.as_ref(), "40", "25"));
            assert_eq!(parsed, expected, "{read:?}");
            if threshold.is_none() {
                ok(general_parse(read.as_ref(), "300", ""));
            }
        }
    }
}
