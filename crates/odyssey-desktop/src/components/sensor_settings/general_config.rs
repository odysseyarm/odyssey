//! The device's general config: what counts as a shot.

use odyssey_hub_server::{HubDevice, ImpactSetting};

use super::field_issue::{FieldChecker, FieldIssue};

// Field names are shared between the parser and the form so an issue can be
// routed back to the input that produced it.
pub(super) const IMPACT_THRESHOLD_FIELD: &str = "Impact threshold";
pub(super) const SUPPRESS_FIELD: &str = "Minimum impact gap";

/// Whether the tracker uses its smart shot detection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SmartShots {
    /// Nobody knows yet, or reading it failed. Writing leaves it as it is.
    #[default]
    Unknown,
    /// The firmware doesn't have it.
    Unsupported,
    Off,
    On,
}

impl SmartShots {
    /// What the device answered.
    pub(super) const fn from_device(on: Option<bool>) -> Self {
        match on {
            None => Self::Unsupported,
            Some(false) => Self::Off,
            Some(true) => Self::On,
        }
    }

    /// What to write to the device, if anything.
    const fn to_device(self) -> Option<bool> {
        match self {
            Self::Unknown | Self::Unsupported => None,
            Self::Off => Some(false),
            Self::On => Some(true),
        }
    }

    pub(super) const fn can_change(self) -> bool {
        self.to_device().is_some()
    }
}

/// When a shot counts without smart detection. Both take every number of their type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Threshold {
    impact_threshold: u8,
    suppress_ms: u8,
}

/// What to write to the device's general config.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GeneralValues {
    smart_shots: Option<bool>,
    /// `None` while smart detection is on. It doesn't use them, so whatever is in the disabled
    /// fields must not block a save.
    threshold: Option<Threshold>,
}

pub(super) fn general_parse(
    smart_shots: SmartShots,
    impact_threshold: &str,
    suppress_ms: &str,
) -> Result<GeneralValues, Vec<FieldIssue>> {
    let threshold = match smart_shots {
        SmartShots::On => None,
        _ => Some(threshold_parse(impact_threshold, suppress_ms)?),
    };
    Ok(GeneralValues {
        smart_shots: smart_shots.to_device(),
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
    if let Some(on) = values.smart_shots {
        device.set_smart_shots(on).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sensor_settings::field_issue::test_support::{issues, ok};

    #[test]
    fn general_collects_every_issue() {
        for smart_shots in [
            SmartShots::Unknown,
            SmartShots::Unsupported,
            SmartShots::Off,
        ] {
            let found = issues(general_parse(smart_shots, "300", ""));
            assert_eq!(
                found.iter().map(|issue| issue.field).collect::<Vec<_>>(),
                [IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD],
                "{smart_shots:?}"
            );
        }
    }

    #[test]
    fn smart_detection_is_written_only_if_it_was_read_and_leaves_the_threshold_alone() {
        let threshold = Some(Threshold {
            impact_threshold: 40,
            suppress_ms: 25,
        });
        for (read, smart_shots, threshold) in [
            (SmartShots::Unknown, None, threshold),
            (SmartShots::from_device(None), None, threshold),
            (SmartShots::from_device(Some(false)), Some(false), threshold),
            (SmartShots::from_device(Some(true)), Some(true), None),
        ] {
            let expected = GeneralValues {
                smart_shots,
                threshold,
            };
            assert_eq!(ok(general_parse(read, "40", "25")), expected, "{read:?}");
        }
        ok(general_parse(SmartShots::On, "300", ""));
    }
}
