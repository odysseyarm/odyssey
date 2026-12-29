//! Turns the numbers typed into the settings form into settings, and collects the issues shown next
//! to bad fields.

use std::fmt::Display;
use std::ops::RangeInclusive;

use odyssey_protocol::NumericSetting;

use super::op_status::OpStatus;

/// A value the user typed that cannot be sent to the device.
#[derive(Clone, PartialEq)]
pub(super) struct FieldIssue {
    pub(super) field: &'static str,
    pub(super) message: String,
}

/// Turns the text of a field into a setting, so a typo is reported instead of silently turning into
/// a default that gets written to the sensor. The issue says which numbers the setting takes.
pub(super) fn parse<S>(field: &'static str, raw: &str) -> Result<S, FieldIssue>
where
    S: NumericSetting<Number: TryFrom<u32>>,
{
    let (min, max) = S::RANGE.into_inner();
    let numbers = match S::STEP {
        Some(step) => format!("from {min} to {max} in steps of {step}"),
        None => format!("from {min} to {max}"),
    };
    parse_with(field, raw, &numbers, S::from_number)
}

/// Makes a setting of the number in a field with `build`. `numbers` tells the user which ones it
/// takes.
fn parse_with<T, S>(
    field: &'static str,
    raw: &str,
    numbers: &str,
    build: impl FnOnce(T) -> Option<S>,
) -> Result<S, FieldIssue>
where
    T: TryFrom<u32>,
{
    let issue = |message| FieldIssue { field, message };
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(issue("Enter a value.".into()));
    }
    let Ok(number) = raw.parse::<u32>() else {
        return Err(issue(format!("Enter a whole number {numbers}.")));
    };
    T::try_from(number)
        .ok()
        .and_then(build)
        .ok_or_else(|| issue(format!("Enter a number {numbers}.")))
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

/// Parses several fields in one pass, remembering every failure so the form
/// can mark all bad fields at once instead of one per attempt.
#[derive(Default)]
pub(super) struct FieldChecker {
    issues: Vec<FieldIssue>,
}

impl FieldChecker {
    /// The setting in a field. `None` means the field was invalid and an issue was recorded.
    pub(super) fn setting<S>(&mut self, field: &'static str, raw: &str) -> Option<S>
    where
        S: NumericSetting<Number: TryFrom<u32>>,
    {
        self.record(parse(field, raw))
    }

    /// The same for a field whose limits depend on another one, or that picks from a list. `build`
    /// makes the setting, and `range` tells the user which numbers it takes.
    pub(super) fn in_range<T, S>(
        &mut self,
        field: &'static str,
        raw: &str,
        range: &RangeInclusive<T>,
        build: impl FnOnce(T) -> Option<S>,
    ) -> Option<S>
    where
        T: Display + TryFrom<u32>,
    {
        let numbers = format!("from {} to {}", range.start(), range.end());
        self.record(parse_with(field, raw, &numbers, build))
    }

    fn record<S>(&mut self, parsed: Result<S, FieldIssue>) -> Option<S> {
        parsed.map_err(|issue| self.issues.push(issue)).ok()
    }

    /// A field that takes every number of its type.
    pub(super) fn byte(&mut self, field: &'static str, raw: &str) -> Option<u8> {
        self.in_range(field, raw, &(0..=u8::MAX), Some)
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
    use odyssey_protocol::pag7665::Gain;

    use super::*;

    #[test]
    fn unsigned_fields_accept_boundaries_and_reject_invalid_input() {
        let byte = |raw| parse_with::<u8, _>("value", raw, "from 0 to 255", Some);
        assert!(matches!(byte("0"), Ok(0)));
        assert!(matches!(byte("255"), Ok(255)));
        assert!(matches!(byte(" 40 "), Ok(40)));
        for raw in ["", " ", "abc", "-1", "1.5", "256", "4294967296"] {
            match byte(raw) {
                Ok(value) => panic!("accepted {raw:?} as {value}"),
                Err(issue) => assert_eq!(issue.field, "value"),
            }
        }
    }

    #[test]
    fn the_message_names_the_numbers_that_a_field_takes() {
        for raw in ["0", "9", "300"] {
            match parse::<Gain>("value", raw) {
                Ok(value) => panic!("accepted {raw:?} as {value:?}"),
                Err(issue) => assert_eq!(issue.message, "Enter a number from 1 to 8."),
            }
        }
    }
}
