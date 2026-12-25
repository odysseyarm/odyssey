//! What the page tells the computer over the link, and the answers.
//!
//! Each message is a line of JSON with the format's version. A photo goes ahead of the message it
//! belongs to, as binary pieces.

use std::sync::Arc;

use nalgebra::Point3;
use serde::{Deserialize, Serialize};

use crate::capture::decode;
use crate::invite::VERSION;
use crate::solved::{Accuracy, Solved};
use crate::{Event, MARKERS, Place, Report};

/// What to do about a result in a newer format.
pub(crate) const UPDATE: &str =
    "Your phone needs a newer Odyssey. Update Odyssey on this computer, then calibrate again.";

/// The most a photo or a line may hold.
pub(crate) const MAX_PHOTO_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024;
/// A problem in words is at most this long, in characters.
const MAX_PROBLEM: usize = 400;

/// From the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum Message {
    /// A photo was taken and checked.
    Photo { report: Report },
    /// All three photos are good, but they give no calibration.
    Refused { problem: String },
    /// The photos give a calibration. `report` is for the photo from the middle, which was sent
    /// before this message.
    Solved {
        markers_m: [[f64; 3]; MARKERS],
        error_m: f64,
        rms_px: f64,
        spread_deg: f64,
        report: Report,
    },
}

#[derive(Serialize, Deserialize)]
struct Versioned<T> {
    v: u8,
    #[serde(flatten)]
    content: T,
}

#[derive(Deserialize)]
struct Version {
    v: u8,
}

/// From the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum Answer {
    /// The calibration arrived and shows on the computer.
    Received,
    /// The app is too old for this page.
    Update,
    /// The message made no sense.
    Invalid,
}

impl Answer {
    pub(crate) fn to_line(self) -> String {
        to_line(self)
    }
}

fn to_line(content: impl Serialize) -> String {
    let versioned = Versioned {
        v: VERSION,
        content,
    };
    serde_json::to_string(&versioned).expect("a message is always valid JSON")
}

impl Message {
    pub(crate) fn solved(solved: &Solved) -> Option<Self> {
        let (accuracy, (_, report)) = (solved.accuracy?, solved.photo.as_ref()?);
        Some(Self::Solved {
            markers_m: solved.markers_m.map(|m| [m.x, m.y, m.z]),
            error_m: accuracy.error_m,
            rms_px: accuracy.rms_px,
            spread_deg: accuracy.spread_deg,
            report: report.clone(),
        })
    }

    pub(crate) fn to_line(&self) -> String {
        to_line(self)
    }
}

/// Reads a message for a screen of `size_m`. `photo` is what arrived before it.
pub(crate) fn receive(
    size_m: [f64; 2],
    line: &str,
    photo: &[u8],
) -> (Option<Event>, Option<Answer>) {
    match serde_json::from_str::<Version>(line) {
        Ok(Version { v }) if v > VERSION => {
            return (Some(Event::Refused(UPDATE.into())), Some(Answer::Update));
        }
        Ok(Version { v: VERSION }) => {}
        _ => return (None, Some(Answer::Invalid)),
    }
    let event = match serde_json::from_str::<Versioned<Message>>(line) {
        Ok(Versioned { content, .. }) => event(size_m, content, photo),
        Err(_) => None,
    };
    let answer = match &event {
        Some(Event::Solved(_)) => Some(Answer::Received),
        Some(_) => None,
        None => Some(Answer::Invalid),
    };
    (event, answer)
}

fn event(size_m: [f64; 2], message: Message, photo: &[u8]) -> Option<Event> {
    match message {
        Message::Photo { mut report } => {
            report.problem = report.problem.map(short);
            Some(Event::Photo(report))
        }
        Message::Refused { problem } => Some(Event::Refused(short(problem))),
        Message::Solved {
            markers_m,
            error_m,
            rms_px,
            spread_deg,
            report,
        } => {
            let image = Arc::new(decode(photo).ok()?);
            let accuracy = Accuracy {
                error_m,
                rms_px,
                spread_deg,
            };
            let report = scaled(report, image.dimensions())?;
            if report.place != Place::Middle || !fits(&report) {
                return None;
            }
            let markers_m = markers_m.map(Point3::from);
            let solved =
                Solved::check(size_m, markers_m, Some(accuracy), Some((image, report))).ok()?;
            Some(Event::Solved(Box::new(solved)))
        }
    }
}

/// `report` for its photo at another size, or `None` if the shape is another one.
fn scaled(mut report: Report, size: (u32, u32)) -> Option<Report> {
    let scale = f64::from(size.0) / f64::from(report.size.0);
    let off = (f64::from(report.size.1) * scale - f64::from(size.1)).abs();
    if report.size.0 == 0 || off > 1.0 {
        return None;
    }
    let points = report.screen.iter_mut().flatten().chain(&mut report.lights);
    for value in points.flatten() {
        *value *= scale;
    }
    report.size = size;
    Some(report)
}

/// Whether everything `report` marks lies in its photo, or close to it.
fn fits(report: &Report) -> bool {
    let (width, height) = (f64::from(report.size.0), f64::from(report.size.1));
    let near = |p: &[f64; 2]| {
        (-width..=2.0 * width).contains(&p[0]) && (-height..=2.0 * height).contains(&p[1])
    };
    report
        .screen
        .is_some_and(|corners| corners.iter().all(near))
        && report.lights.iter().all(near)
}

fn short(text: String) -> String {
    match text.char_indices().nth(MAX_PROBLEM) {
        Some((end, _)) => text[..end].to_owned(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::tests::{SIZE_M, photo, resized, same_markers, solve_three};

    #[test]
    fn a_calibration_arrives_as_it_was_sent() {
        let solved = solve_three();
        let line = Message::solved(&solved).unwrap().to_line();
        let (event, answer) = receive(SIZE_M, &line, &photo(0.0));
        assert_eq!(answer, Some(Answer::Received));
        let Some(Event::Solved(received)) = event else {
            panic!("no calibration");
        };
        assert!(same_markers(&received, &solved));
        let error_m = |s: &Solved| s.accuracy.unwrap().error_m;
        assert!((error_m(&received) - error_m(&solved)).abs() < 1e-12);
        let (_, report) = received.photo.unwrap();
        assert_eq!((report.place, report.lights.len()), (Place::Middle, 6));

        // A smaller photo saves time. What is marked in it moves along.
        let small = resized(&photo(0.0), 800);
        let (Some(Event::Solved(received)), _) = receive(SIZE_M, &line, &small) else {
            panic!("no calibration");
        };
        let (image, smaller) = received.photo.unwrap();
        assert_eq!((image.width(), smaller.size), (800, (800, 600)));
        for (a, b) in smaller.lights.iter().zip(&report.lights) {
            assert!((2.0 * a[0] - b[0]).abs() < 1e-6 && (2.0 * a[1] - b[1]).abs() < 1e-6);
        }
        let (event, _) = receive(SIZE_M, &line, &resized(&photo(0.0), 700));
        assert!(event.is_none(), "another shape");
    }

    #[test]
    fn a_newer_page_asks_for_an_update() {
        let line = format!(r#"{{"v":{},"type":"something new"}}"#, VERSION + 1);
        let (event, answer) = receive(SIZE_M, &line, &[]);
        assert!(matches!(event, Some(Event::Refused(why)) if why.contains("Update Odyssey")));
        assert_eq!(answer, Some(Answer::Update));
    }

    #[test]
    fn turns_away_what_is_not_a_calibration_of_the_screen() {
        let solved = solve_three();
        let jpeg = photo(0.0);
        let send = |size_m, solved: &Solved, photo: &[u8]| {
            receive(size_m, &Message::solved(solved).unwrap().to_line(), photo)
        };
        let invalid = |(event, answer): (Option<Event>, Option<Answer>)| {
            assert!(event.is_none());
            assert_eq!(answer, Some(Answer::Invalid));
        };
        invalid(send(SIZE_M, &solved, b"not a photo"));
        // Measured for a much bigger screen.
        invalid(send([0.6, 0.34], &solved, &jpeg));
        let mut far = solved.clone();
        far.markers_m[0].z = 0.5;
        invalid(send(SIZE_M, &far, &jpeg));
        let mut unsure = solved;
        unsure.accuracy.as_mut().unwrap().error_m = 0.02;
        invalid(send(SIZE_M, &unsure, &jpeg));
        for line in ["", "{}", r#"{"v":1}"#, r#"{"v":1,"type":"other"}"#] {
            invalid(receive(SIZE_M, line, &[]));
        }
    }
}
