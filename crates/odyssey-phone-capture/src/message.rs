//! What the page tells the computer over the link, and the answers.
//!
//! Each message is a line of JSON with the format's version. A photo goes ahead of the message it
//! belongs to, as binary pieces.

use std::sync::Arc;

use nalgebra::{Point3, Vector3};
use odyssey_common::ScreenSurface;
use serde::{Deserialize, Serialize};

use crate::capture::decode;
use crate::invite::VERSION;
use crate::solved::{Accuracy, Solved, Target};
use crate::{Event, MARKERS, Place, Report};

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
        markers_m: Box<[[f64; 3]; MARKERS]>,
        /// The shape of a projected picture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        surface: Option<ScreenSurface>,
        /// Which way is down in the frame of `markers_m`, if the phone knows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        down: Option<[f64; 3]>,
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

/// From the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum Answer {
    /// The calibration arrived and shows on the computer.
    Received,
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
            markers_m: Box::new(solved.markers_m.map(|m| [m.x, m.y, m.z])),
            surface: solved.surface.clone(),
            down: solved.down.map(Into::into),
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

/// Reads a message about `target`. `photo` is what arrived before it.
pub(crate) fn receive(target: Target, line: &str, photo: &[u8]) -> (Option<Event>, Option<Answer>) {
    let event = match serde_json::from_str::<Versioned<Message>>(line) {
        Ok(Versioned {
            v: VERSION,
            content,
        }) => event(target, content, photo),
        _ => None,
    };
    let answer = match &event {
        Some(Event::Solved(_)) => Some(Answer::Received),
        Some(_) => None,
        None => Some(Answer::Invalid),
    };
    (event, answer)
}

fn event(target: Target, message: Message, photo: &[u8]) -> Option<Event> {
    match message {
        Message::Photo { mut report } => {
            report.problem = report.problem.map(short);
            Some(Event::Photo(report))
        }
        Message::Refused { problem } => Some(Event::Refused(short(problem))),
        Message::Solved {
            markers_m,
            surface,
            down,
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
            let photo = Some((image, report));
            let down = down.map(Vector3::from);
            let solved =
                Solved::check(target, markers_m, surface, down, Some(accuracy), photo).ok()?;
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
    use crate::Picture;
    use crate::capture::tests::{bent, leaning, photo, resized, same_markers, solve_three, target};

    #[test]
    fn the_format_stays_the_same() {
        // The website's page and Desktop only fit together with the same format. If this has to
        // change, `VERSION` has to change too.
        let report = Report {
            place: Place::Middle,
            problem: None,
            size: (1600, 1200),
            screen: Some([[1.5, 2.5], [3.5, 2.5], [3.5, 4.5], [1.5, 4.5]]),
            lights: vec![[5.5, 6.5]],
        };
        let solved = Message::Solved {
            markers_m: Box::new([[0.5, 0.25, 0.125]; MARKERS]),
            surface: Some(ScreenSurface {
                columns: 2,
                rows: 2,
                positions_m: vec![[0.5, 1.5, 2.5]],
            }),
            down: Some([0.0, 1.0, 0.5]),
            error_m: 0.001,
            rms_px: 0.5,
            spread_deg: 60.5,
            report: report.clone(),
        };
        let refused = Message::Refused {
            problem: "Too far".into(),
        };
        for (message, line) in [
            (
                Message::Photo { report },
                r#"{"v":2,"type":"photo","report":{"place":"middle","problem":null,"size":[1600,1200],"screen":[[1.5,2.5],[3.5,2.5],[3.5,4.5],[1.5,4.5]],"lights":[[5.5,6.5]]}}"#,
            ),
            (refused, r#"{"v":2,"type":"refused","problem":"Too far"}"#),
            (
                solved,
                r#"{"v":2,"type":"solved","markers_m":[[0.5,0.25,0.125],[0.5,0.25,0.125],[0.5,0.25,0.125],[0.5,0.25,0.125],[0.5,0.25,0.125],[0.5,0.25,0.125]],"surface":{"columns":2,"rows":2,"positions_m":[[0.5,1.5,2.5]]},"down":[0.0,1.0,0.5],"error_m":0.001,"rms_px":0.5,"spread_deg":60.5,"report":{"place":"middle","problem":null,"size":[1600,1200],"screen":[[1.5,2.5],[3.5,2.5],[3.5,4.5],[1.5,4.5]],"lights":[[5.5,6.5]]}}"#,
            ),
        ] {
            assert_eq!(message.to_line(), line);
        }
        assert_eq!(Answer::Received.to_line(), r#"{"v":2,"type":"received"}"#);
        assert_eq!(Answer::Invalid.to_line(), r#"{"v":2,"type":"invalid"}"#);
    }

    #[test]
    fn a_calibration_arrives_as_it_was_sent() {
        let solved = solve_three();
        let line = Message::solved(&solved).unwrap().to_line();
        let (event, answer) = receive(target(), &line, &photo(0.0));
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
        let (Some(Event::Solved(received)), _) = receive(target(), &line, &small) else {
            panic!("no calibration");
        };
        let (image, smaller) = received.photo.unwrap();
        assert_eq!((image.width(), smaller.size), (800, (800, 600)));
        for (a, b) in smaller.lights.iter().zip(&report.lights) {
            assert!((2.0 * a[0] - b[0]).abs() < 1e-6 && (2.0 * a[1] - b[1]).abs() < 1e-6);
        }
        let (event, _) = receive(target(), &line, &resized(&photo(0.0), 700));
        assert!(event.is_none(), "another shape");
    }

    #[test]
    fn a_projected_pictures_shape_arrives_with_it() {
        let projected = Target {
            picture: Picture::Projected,
            ..target()
        };
        let solved = Solved {
            surface: Some(bent()),
            ..solve_three()
        };
        let send = |target, solved: &Solved| {
            let line = Message::solved(solved).unwrap().to_line();
            assert!(line.len() < MAX_LINE_BYTES, "{} bytes", line.len());
            receive(target, &line, &photo(0.0)).0
        };
        let Some(Event::Solved(received)) = send(projected, &solved) else {
            panic!("no calibration");
        };
        assert_eq!(received.surface, solved.surface);
        received.calibration().validate().unwrap();

        assert!(send(target(), &solved).is_none(), "a TV is flat");
        for (vertex, moved) in [(0, 0.4), (40, 0.1)] {
            let mut wrong = solved.clone();
            wrong.surface.as_mut().unwrap().positions_m[vertex][0] += moved;
            assert!(send(projected, &wrong).is_none(), "far off, or folded");
        }
    }

    #[test]
    fn how_the_screen_leans_arrives_with_it() {
        let solved = solve_three();
        let send = |down| {
            let solved = Solved {
                down,
                ..solved.clone()
            };
            let line = Message::solved(&solved).unwrap().to_line();
            assert_eq!(line.contains("down"), down.is_some());
            match receive(target(), &line, &photo(0.0)).0 {
                Some(Event::Solved(received)) => Some(received),
                _ => None,
            }
        };
        let received = send(Some(leaning(7.0))).unwrap();
        let down = received.down.unwrap();
        assert!((down - leaning(7.0)).norm() < 1e-12);
        let calibration = received.calibration();
        calibration.validate().unwrap();
        assert!((calibration.rotation * Vector3::y() - down.cast()).norm() < 1e-6);

        // What a phone sends that doesn't know.
        assert_eq!(send(None).unwrap().down, None);
        for impossible in [leaning(60.0), Vector3::zeros(), -Vector3::y()] {
            assert!(send(Some(impossible)).is_none(), "{impossible}");
        }
    }

    #[test]
    fn turns_away_what_is_not_a_calibration_of_the_screen() {
        let solved = solve_three();
        let jpeg = photo(0.0);
        let send = |target, solved: &Solved, photo: &[u8]| {
            receive(target, &Message::solved(solved).unwrap().to_line(), photo)
        };
        let invalid = |(event, answer): (Option<Event>, Option<Answer>)| {
            assert!(event.is_none());
            assert_eq!(answer, Some(Answer::Invalid));
        };
        invalid(send(target(), &solved, b"not a photo"));
        let line = Message::solved(&solved).unwrap().to_line();
        let other = line.replacen(&VERSION.to_string(), &(VERSION + 1).to_string(), 1);
        invalid(receive(target(), &other, &jpeg));
        // Measured for a much bigger screen.
        let small = Target {
            size_m: [0.6, 0.34],
            ..target()
        };
        invalid(send(small, &solved, &jpeg));
        // A projected picture's shape is missing.
        let projected = Target {
            picture: Picture::Projected,
            ..target()
        };
        invalid(send(projected, &solved, &jpeg));
        let mut far = solved.clone();
        far.markers_m[0].z = 0.5;
        invalid(send(target(), &far, &jpeg));
        let mut unsure = solved;
        unsure.accuracy.as_mut().unwrap().error_m = 0.02;
        invalid(send(target(), &unsure, &jpeg));
        for line in ["", "{}", r#"{"v":2}"#, r#"{"v":2,"type":"other"}"#] {
            invalid(receive(target(), line, &[]));
        }
    }
}
