//! Screens: which `screen_<id>.json` files exist, which screen a new
//! calibration should default to, and how a screen id is shown.
//!
//! The id is 0-based because it names the file the hub reads; people see it
//! 1-based ("Screen 1"). [`screen_label`] is the one place that maps between
//! the two.

use std::path::Path;

use chrono::{DateTime, TimeZone};
use odyssey_autocalib::session::Correction;
use odyssey_common::MAX_SCREEN_ID;
use odyssey_hub_common::config::screen_file_name;

pub(crate) const SCREEN_COUNT: usize = MAX_SCREEN_ID as usize + 1;

/// The name people see for screen `id`, counted from 1.
pub(crate) fn screen_label(id: u8) -> String {
    format!("Screen {}", u32::from(id) + 1)
}

/// For each screen id, whether a calibration file is saved in `screens_dir`.
pub(crate) fn saved_screens(screens_dir: &Path) -> [bool; SCREEN_COUNT] {
    std::array::from_fn(|id| screens_dir.join(screen_file_name(id as u8)).is_file())
}

/// `Dec 16`, the day `at_unix_ms` falls on in `tz`.
pub(crate) fn date_label<Tz>(at_unix_ms: u64, tz: &Tz) -> String
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    let at = i64::try_from(at_unix_ms).unwrap_or(i64::MAX);
    DateTime::from_timestamp_millis(at).map_or_else(String::new, |t| {
        t.with_timezone(tz).format("%b %-d").to_string()
    })
}

/// Items joined the way a sentence lists them, with an Oxford comma.
fn join_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
    }
}

/// Markers are 0-based in the file and 1-based on screen.
fn marker_numbers(correction: &Correction) -> Vec<String> {
    correction
        .moved
        .iter()
        .map(|m| (m.marker + 1).to_string())
        .collect()
}

/// The quiet line under a screen the hub corrected on its own.
pub(crate) fn correction_note<Tz>(correction: &Correction, tz: &Tz) -> String
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    let date = date_label(correction.at_unix_ms, tz);
    let moved = &correction.moved;
    if moved.is_empty() {
        return format!("Calibration updated automatically on {date}.");
    }
    let plural = if moved.len() == 1 {
        "Marker"
    } else {
        "Markers"
    };
    let distances: Vec<String> = moved
        .iter()
        .map(|m| format!("{:.1} cm", m.shift_m[0].hypot(m.shift_m[1]) * 100.0))
        .collect();
    format!(
        "Calibration updated automatically on {date}. {plural} {} had moved {}.",
        join_list(&marker_numbers(correction)),
        join_list(&distances),
    )
}

/// The screen id to preselect: the one last calibrated for this monitor, else the first. Most
/// setups have one screen, and a monitor whose key changed (a new resolution or scale) is still
/// that screen. Review asks before replacing a calibration, so a second screen is never
/// overwritten silently.
pub(crate) fn default_screen(remembered: Option<u8>) -> u8 {
    remembered
        .filter(|&id| usize::from(id) < SCREEN_COUNT)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(ids: &[usize]) -> [bool; SCREEN_COUNT] {
        std::array::from_fn(|i| ids.contains(&i))
    }

    fn correction(at_unix_ms: u64, moved: &[(usize, [f32; 2])]) -> Correction {
        Correction {
            screen_id: 0,
            at_unix_ms,
            moved: moved
                .iter()
                .map(
                    |&(marker, shift_m)| odyssey_autocalib::session::MovedMarker {
                        marker,
                        shift_m,
                    },
                )
                .collect(),
            previous: odyssey_common::ScreenCalibration {
                surface: None,
                rotation: nalgebra::UnitQuaternion::identity(),
                homography: nalgebra::Matrix3::identity(),
                object_points: std::array::from_fn(|_| nalgebra::Point3::origin()),
            },
        }
    }

    // 2026-12-16 12:00 UTC.
    const DEC_16: u64 = 1_797_422_400_000;

    #[test]
    fn correction_note_names_markers_from_one_rounds_cm_and_gives_the_date() {
        let one = correction(DEC_16, &[(4, [0.021, 0.0])]);
        assert_eq!(
            correction_note(&one, &chrono::Utc),
            "Calibration updated automatically on Dec 16. Marker 5 had moved 2.1 cm."
        );
        let many = correction(
            DEC_16,
            &[(1, [0.0, 0.012]), (4, [0.021, 0.0]), (5, [0.003, 0.004])],
        );
        assert_eq!(
            correction_note(&many, &chrono::Utc),
            "Calibration updated automatically on Dec 16. Markers 2, 5, and 6 had moved 1.2 cm, 2.1 cm, and 0.5 cm."
        );
    }

    #[test]
    fn people_count_screens_from_one() {
        assert_eq!(screen_label(0), "Screen 1");
        assert_eq!(screen_label(5), "Screen 6");
    }

    #[test]
    fn remembered_screen_wins_even_when_it_is_already_calibrated() {
        assert_eq!(default_screen(Some(2)), 2);
    }

    #[test]
    fn without_a_memory_the_first_screen_is_used() {
        assert_eq!(default_screen(None), 0);
    }

    #[test]
    fn a_remembered_screen_that_no_longer_exists_is_ignored() {
        assert_eq!(default_screen(Some(200)), 0);
    }

    #[test]
    fn saved_screens_follow_the_files_on_disk() {
        let dir = std::env::temp_dir().join(format!("odyssey-screens-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(screen_file_name(1)), "{}").unwrap();
        std::fs::write(dir.join(screen_file_name(4)), "{}").unwrap();
        std::fs::write(dir.join("screen_9.json"), "{}").unwrap();
        assert_eq!(saved_screens(&dir), saved(&[1, 4]));
        let _ = std::fs::remove_dir_all(dir);
    }
}
