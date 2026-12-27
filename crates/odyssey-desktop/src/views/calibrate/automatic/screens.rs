//! Screens: which `screen_<id>.json` files exist, which screen a new
//! calibration should default to, and how a screen id is shown.
//!
//! The id is 0-based because it names the file the hub reads; people see it
//! 1-based ("Screen 1"). [`screen_label`] is the one place that maps between
//! the two.

use std::path::Path;

use chrono::{DateTime, Local, TimeZone};
use gpui::{Div, Styled as _};
use odyssey_autocalib::session::Correction;
use odyssey_common::{MAX_SCREEN_ID, MarkerPower};
use odyssey_hub_common::config::{self, screen_file_name};

use crate::theme::Palette;

pub(crate) const SCREEN_COUNT: usize = MAX_SCREEN_ID as usize + 1;

/// The name people see for screen `id`, counted from 1.
pub(crate) fn screen_label(id: u8) -> String {
    format!("Screen {}", u32::from(id) + 1)
}

/// For each screen id, whether a calibration file is saved in `screens_dir`.
pub(crate) fn saved_screens(screens_dir: &Path) -> [bool; SCREEN_COUNT] {
    std::array::from_fn(|id| screens_dir.join(screen_file_name(id as u8)).is_file())
}

/// [`saved_screens`] in the user's screens directory, read off the UI thread.
pub(crate) async fn read_saved_screens() -> [bool; SCREEN_COUNT] {
    tokio::task::spawn_blocking(|| {
        config::screens_dir().map_or([false; SCREEN_COUNT], |dir| saved_screens(&dir))
    })
    .await
    .unwrap_or_default()
}

/// For each screen id, whether its saved calibration has high-power markers.
pub(crate) async fn high_power_screens() -> [bool; SCREEN_COUNT] {
    let mut high = [false; SCREEN_COUNT];
    for (id, screen) in config::screen_calibrations_async().await.calibrations {
        if let Some(high) = high.get_mut(usize::from(id)) {
            *high = screen.marker_power == MarkerPower::High;
        }
    }
    high
}

/// The marker power a new calibration starts with. Recalibrating a screen keeps its high power.
/// Its low power isn't kept for a projector, because calibrations from before the question was
/// asked all say low.
pub(crate) fn default_power(was_high: bool, projector: bool) -> MarkerPower {
    MarkerPower::suggested(projector || was_high)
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

/// When and how a screen's calibration last changed, from its history, newest first.
pub(crate) fn history_summary(history: &[Correction]) -> String {
    match history.first() {
        Some(newest) if newest.moved.is_empty() => {
            format!("Recalibrated on {}", date_label(newest.at_unix_ms, &Local))
        }
        Some(newest) => format!(
            "Updated automatically on {}",
            date_label(newest.at_unix_ms, &Local)
        ),
        None => "No earlier versions yet".to_owned(),
    }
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
        return format!("Calibration replaced on {date}.");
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

/// Picture size of the correction diagram, in its own pixels.
const DIAGRAM: (u32, u32) = (320, 200);
const DIAGRAM_MARGIN: f32 = 28.0;
/// Shortest drawn marker shift, in diagram pixels.
const DIAGRAM_MIN_SHIFT_PX: f32 = 18.0;

/// The stored marker pattern with each marker numbered from 1, and a line from where each
/// moved marker was toward where the correction put it, so "marker 5" in the note has a place.
pub(crate) fn correction_diagram(p: &Palette, correction: &Correction) -> Div {
    let previous = correction.previous.object_points.map(|q| [q.x, q.y]);
    let (min_x, max_x, min_y, max_y) = previous.iter().fold(
        (f32::MAX, f32::MIN, f32::MAX, f32::MIN),
        |(a, b, c, d), q| (a.min(q[0]), b.max(q[0]), c.min(q[1]), d.max(q[1])),
    );
    let (w, h) = (DIAGRAM.0 as f32, DIAGRAM.1 as f32);
    let inset = DIAGRAM_MARGIN + DIAGRAM_MIN_SHIFT_PX;
    let scale = ((w - 2.0 * inset) / (max_x - min_x).max(1e-3))
        .min((h - 2.0 * inset) / (max_y - min_y).max(1e-3));
    let left = (w - (max_x - min_x) * scale) / 2.0;
    let top = (h - (max_y - min_y) * scale) / 2.0;
    let to_px = move |q: [f32; 2]| [left + (q[0] - min_x) * scale, top + (q[1] - min_y) * scale];
    let was = previous.map(to_px);
    // Centimeter shifts on a meter-wide screen would be a few pixels long, so each drawn shift
    // keeps its direction but is stretched to a readable length; the note states the distance.
    let mut now = was;
    for m in &correction.moved {
        let [dx, dy] = m.shift_m;
        let length = dx.hypot(dy);
        if let Some(point) = now.get_mut(m.marker)
            && length > 0.0
        {
            let drawn = (length * scale).max(DIAGRAM_MIN_SHIFT_PX);
            point[0] += dx / length * drawn;
            point[1] += dy / length * drawn;
        }
    }
    let moved_ids: Vec<usize> = correction.moved.iter().map(|m| m.marker).collect();
    let (muted, accent, line) = (p.fg_muted, p.accent, p.line);
    let edge = DIAGRAM_MARGIN / 2.0;
    let outline = [
        [edge, edge],
        [DIAGRAM.0 as f32 - edge, edge],
        [DIAGRAM.0 as f32 - edge, DIAGRAM.1 as f32 - edge],
        [edge, DIAGRAM.1 as f32 - edge],
    ];
    let labels = now
        .iter()
        .enumerate()
        .map(|(i, q)| {
            let color = if moved_ids.contains(&i) {
                accent
            } else {
                muted
            };
            gpui_label(q[0] + 8.0, q[1] - 18.0, color, (i + 1).to_string())
        })
        .collect();
    crate::components::wizard::overlay_image(
        None,
        DIAGRAM.0,
        DIAGRAM.1,
        move |canvas, window| {
            canvas.stroke_path(window, &outline, true, 1.5, line);
            for (i, (from, to)) in was.iter().zip(&now).enumerate() {
                if moved_ids.contains(&i) {
                    canvas.stroke_circle(window, *from, 4.0, 1.0, muted);
                    canvas.stroke_path(window, &[*from, *to], false, 1.5, accent);
                    canvas.stroke_circle(window, *to, 6.0, 2.0, accent);
                } else {
                    canvas.stroke_circle(window, *to, 5.0, 1.5, muted);
                }
            }
        },
        labels,
    )
    .bg(p.surface)
    .border_1()
    .border_color(p.line)
}

fn gpui_label(x: f32, y: f32, color: gpui::Rgba, text: String) -> gpui::AnyElement {
    crate::components::wizard::overlay_label(x, y, DIAGRAM.0, DIAGRAM.1, color, text)
}

/// What saving does to the calibration that a screen has.
pub(crate) const SAVING_REPLACES: &str =
    "Saving replaces it, and Calibration history keeps the old one.";

pub(crate) fn replaces_note(id: u8) -> String {
    format!(
        "{} already has a calibration. {SAVING_REPLACES}",
        screen_label(id)
    )
}

/// The screen id to preselect: the one last calibrated for this monitor, else the first. Most
/// setups have one screen, and a monitor whose key changed (a new resolution or scale) is still
/// that screen. If it is a second screen after all, the notes on Setup and Review say what saving
/// replaces, and Undo and Calibration history bring the old calibration back.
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
                marker_power: MarkerPower::default(),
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
    fn recalibrating_keeps_high_power_but_not_a_projectors_low_power() {
        assert_eq!(default_power(true, false), MarkerPower::High);
        assert_eq!(default_power(false, false), MarkerPower::Low);
        assert_eq!(default_power(false, true), MarkerPower::High);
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
