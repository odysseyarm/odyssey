//! Validation of the numbers typed into the settings form, and the issues shown next to bad
//! fields.

use std::fmt::Display;
use std::ops::RangeInclusive;

use super::op_status::OpStatus;

/// A value the user typed that cannot be sent to the device.
#[derive(Clone, PartialEq)]
pub(super) struct FieldIssue {
    pub(super) field: &'static str,
    pub(super) message: String,
}

/// Parses an unsigned field and bounds it, so a typo is reported instead of
/// silently turning into a default that gets written to the sensor.
fn parse_in<T>(field: &'static str, raw: &str, range: &RangeInclusive<T>) -> Result<T, FieldIssue>
where
    T: Display + PartialOrd + TryFrom<u32>,
{
    let issue = |message| FieldIssue { field, message };
    let (min, max) = (range.start(), range.end());
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(issue("Enter a value.".into()));
    }
    let Ok(number) = raw.parse::<u32>() else {
        return Err(issue(format!("Enter a whole number from {min} to {max}.")));
    };
    T::try_from(number)
        .ok()
        .filter(|value| range.contains(value))
        .ok_or_else(|| issue(format!("Enter a number from {min} to {max}.")))
}

pub(super) fn issue_for<'a>(issues: &'a [FieldIssue], field: &str) -> Option<&'a str> {
    issues
        .iter()
        .find(|i| i.field == field)
        .map(|i| i.message.as_str())
}

/// The message to show next to `field`, or `None` while issues are hidden
/// (before the first load, empty fields are "not loaded yet", not "invalid").
pub(super) fn visible_issue(
    issues: &[FieldIssue],
    field: &str,
    show_issues: bool,
) -> Option<String> {
    if !show_issues {
        return None;
    }
    issue_for(issues, field).map(str::to_string)
}

/// Validates several fields in one pass, remembering every failure so the form
/// can mark all bad fields at once instead of one per attempt.
#[derive(Default)]
pub(super) struct FieldChecker {
    issues: Vec<FieldIssue>,
}

impl FieldChecker {
    /// `None` means the field was invalid and an issue was recorded.
    pub(super) fn check<T>(
        &mut self,
        field: &'static str,
        raw: &str,
        range: &RangeInclusive<T>,
    ) -> Option<T>
    where
        T: Display + PartialOrd + TryFrom<u32>,
    {
        parse_in(field, raw, range)
            .map_err(|issue| self.issues.push(issue))
            .ok()
    }

    /// The recorded issues. Call after a failed `let ... else` on the checked
    /// values, which implies at least one was recorded.
    pub(super) fn into_issues(self) -> Vec<FieldIssue> {
        self.issues
    }
}

/// Summarises invalid input without repeating every message. The offending
/// fields are already marked in place.
pub(super) fn invalid_status(issues: &[FieldIssue]) -> OpStatus {
    let fields: Vec<&str> = issues.iter().map(|i| i.field).collect();
    let noun = if fields.len() == 1 { "field" } else { "fields" };
    OpStatus::Failed {
        summary: format!("Check the highlighted {noun}: {}", fields.join(", ")),
        detail: None,
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use super::FieldIssue;

    pub(in super::super) fn ok<T>(result: Result<T, Vec<FieldIssue>>) -> T {
        match result {
            Ok(value) => value,
            Err(issues) => panic!(
                "unexpected issues: {:?}",
                issues.iter().map(|issue| issue.field).collect::<Vec<_>>()
            ),
        }
    }

    pub(in super::super) fn issues<T>(result: Result<T, Vec<FieldIssue>>) -> Vec<FieldIssue> {
        match result {
            Ok(_) => panic!("expected issues"),
            Err(issues) => issues,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_fields_accept_boundaries_and_reject_invalid_input() {
        assert!(matches!(parse_in("f", "0", &(0..=u8::MAX)), Ok(0)));
        assert!(matches!(parse_in("f", "255", &(0..=u8::MAX)), Ok(255)));
        assert!(matches!(parse_in("f", " 40 ", &(0..=u8::MAX)), Ok(40)));
        for raw in ["", " ", "abc", "-1", "1.5", "256", "4294967296"] {
            match parse_in("value", raw, &(0..=u8::MAX)) {
                Ok(value) => panic!("accepted {raw:?} as {value}"),
                Err(issue) => assert_eq!(issue.field, "value"),
            }
        }
    }

    #[test]
    fn the_message_names_the_numbers_that_a_field_takes() {
        for raw in ["0", "9", "300"] {
            match parse_in::<u8>("value", raw, &(1..=8)) {
                Ok(value) => panic!("accepted {raw:?} as {value}"),
                Err(issue) => assert_eq!(issue.message, "Enter a number from 1 to 8."),
            }
        }
    }
}
