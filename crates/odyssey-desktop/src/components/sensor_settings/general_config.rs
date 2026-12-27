//! The device's general config: the impact threshold and the minimum gap between impacts.

use odyssey_hub_client::client::DeviceClient;

use super::field_issue::{FieldChecker, FieldIssue};

/// Config `kind` ids understood by the hub's read and write config calls.
pub(super) const IMPACT_THRESHOLD_CONFIG: u8 = 0;
pub(super) const SUPPRESS_CONFIG: u8 = 1;

// Field names are shared between the validator and the form so an issue can be
// routed back to the input that produced it.
pub(super) const IMPACT_THRESHOLD_FIELD: &str = "Impact threshold";
pub(super) const SUPPRESS_FIELD: &str = "Minimum impact gap";

/// The fields that live in the device's general config, already validated.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct GeneralValues {
    pub(super) impact_threshold: u8,
    pub(super) suppress_ms: u8,
}

pub(super) fn general_validate(
    impact_threshold: &str,
    suppress_ms: &str,
) -> Result<GeneralValues, Vec<FieldIssue>> {
    let mut check = FieldChecker::default();
    let impact_threshold = check.check(IMPACT_THRESHOLD_FIELD, impact_threshold, &(0..=u8::MAX));
    let suppress_ms = check.check(SUPPRESS_FIELD, suppress_ms, &(0..=u8::MAX));

    let (Some(impact_threshold), Some(suppress_ms)) = (impact_threshold, suppress_ms) else {
        return Err(check.into_issues());
    };
    Ok(GeneralValues {
        impact_threshold,
        suppress_ms,
    })
}

/// Writes the general config. Callers validate first, so a typo in one field
/// cannot leave the device holding a half-applied set.
pub(super) async fn write_general_config(
    client: &DeviceClient,
    values: GeneralValues,
) -> eros::Result<()> {
    client
        .write_config(IMPACT_THRESHOLD_CONFIG, values.impact_threshold)
        .await?;
    client
        .write_config(SUPPRESS_CONFIG, values.suppress_ms)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::sensor_settings::field_issue::test_support::issues;

    #[test]
    fn general_collects_every_issue() {
        let found = issues(general_validate("300", ""));
        assert_eq!(
            found.iter().map(|issue| issue.field).collect::<Vec<_>>(),
            [IMPACT_THRESHOLD_FIELD, SUPPRESS_FIELD]
        );
    }
}
