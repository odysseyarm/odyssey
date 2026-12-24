//! The three photos: what each one shows, and what they give together.

use std::sync::Arc;

use image::{ImageError, ImageFormat, ImageReader, Limits, RgbImage};
use nalgebra::Point2;
use odyssey_autocalib::pattern::{DetectFailure, EdgeCheck, SideSet};
use odyssey_autocalib::phone::{self, PhoneError, Photo};
use serde::{Deserialize, Serialize};

use crate::{Screen, Solved};

/// A photo from the side must be at least this far to it, in degrees. The page asks for about
/// 35, and the solver needs 20 between the outer two.
const MIN_SIDE_DEG: f64 = 15.0;
/// Farther to the side than this, in degrees, the dots get too narrow to trust.
const MAX_SIDE_DEG: f64 = 60.0;
/// A side of the picture counts as cut off when this many photos show it so. In one photo,
/// something in front of the screen can hide its border.
const PHOTOS_THAT_SHOW_CROPPING: usize = 2;
/// The most pixels along a photo's side. The page shrinks photos below this before sending.
const MAX_SIDE_PX: u32 = 4096;

/// Where a photo is taken from, seen by someone who faces the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Left,
    Middle,
    Right,
}

/// What one photo shows, for the page to draw over it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Report {
    pub place: Place,
    /// Why the photo can't be used and what to do, or `None` if it can.
    pub problem: Option<String>,
    /// Width and height in pixels.
    pub size: (u32, u32),
    /// The picture's corners from the top left, clockwise, in pixels.
    pub screen: Option<[[f64; 2]; 4]>,
    /// The markers' lights in pixels: the ones picked if the photos fit together, and before
    /// that everything that could be one.
    pub lights: Vec<[f64; 2]>,
}

/// How far the three photos have come.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub(crate) struct Progress {
    pub photos: Vec<Report>,
    /// Set once all three photos are good on their own.
    pub result: Option<Outcome>,
}

impl Progress {
    /// Why three good photos give no calibration, if that is so.
    pub(crate) fn problem(&self) -> Option<&str> {
        self.result.as_ref()?.problem.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Outcome {
    /// Why the photos give no calibration and what to do, or `None` if they do.
    pub problem: Option<String>,
}

/// A photo that can be used.
struct Good {
    photo: Photo,
    image: Arc<RgbImage>,
}

pub(crate) struct Capture {
    screen: Screen,
    photos: [Option<(Report, Option<Good>)>; 3],
    outcome: Option<Outcome>,
}

impl Capture {
    pub(crate) fn new(screen: Screen) -> Self {
        Self {
            screen,
            photos: [None, None, None],
            outcome: None,
        }
    }

    pub(crate) fn progress(&self) -> Progress {
        Progress {
            photos: self.photos.iter().flatten().map(|p| p.0.clone()).collect(),
            result: self.outcome.clone(),
        }
    }

    /// Checks a photo in JPEG format and keeps it in place of an earlier one from the same
    /// `place`. Returns the calibration once the photos give one.
    pub(crate) fn add(&mut self, place: Place, jpeg: &[u8]) -> (Report, Option<Solved>) {
        let (report, good) = match decode(jpeg) {
            Ok(image) => {
                let (report, photo) = self.check(place, &image);
                let image = Arc::new(image);
                (report, photo.map(|photo| Good { photo, image }))
            }
            Err(error) => {
                tracing::warn!("a photo from the phone can't be read: {error}");
                let problem = "Couldn't read this photo. Take it again.".to_owned();
                (Report::unusable(place, problem, (0, 0)), None)
            }
        };
        self.photos[place as usize] = Some((report, good));
        let solved = self.solve();
        let report = self.photos[place as usize].as_ref().map(|p| p.0.clone());
        (report.expect("the photo was just stored"), solved)
    }

    fn check(&self, place: Place, image: &RgbImage) -> (Report, Option<Photo>) {
        let Screen {
            size_m, pattern, ..
        } = &self.screen;
        let photo = match phone::read_photo(pattern, image, size_m[1]) {
            Ok(photo) => photo,
            Err(failure) => {
                tracing::info!("no screen in the photo from the {place:?}: {failure}");
                let problem = match failure {
                    DetectFailure::NoDots { .. } => {
                        "Couldn't find the dots. Fit the whole screen in the photo and hold the phone still, then take it again."
                    }
                    DetectFailure::NoGrid { .. } => {
                        "Couldn't see all of the dots. Make sure nothing covers the screen or reflects in it, then take the photo again."
                    }
                };
                return (
                    Report::unusable(place, problem.to_owned(), image.dimensions()),
                    None,
                );
            }
        };
        let point = |p: &Point2<f64>| [p.x, p.y];
        let side = side_problem(place, phone::viewing_angle(*size_m, &photo));
        // Circles help only when the lights are the problem.
        let lights = if side.is_none() { &*photo.lights } else { &[] };
        let problem = side.or_else(|| lights_problem(photo.lights.len()));
        let report = Report {
            place,
            problem,
            size: photo.size_px,
            screen: Some(photo.screen.quad_px.each_ref().map(point)),
            lights: lights.iter().map(|l| point(&l.center)).collect(),
        };
        let photo = report.problem.is_none().then_some(photo);
        (report, photo)
    }

    /// Puts the photos together once all three are good.
    fn solve(&mut self) -> Option<Solved> {
        self.outcome = None;
        let [Some((_, Some(a))), Some((_, Some(b))), Some((_, Some(c)))] = &self.photos else {
            return None;
        };
        let photos = [a, b, c].map(|good| good.photo.clone());
        let images = [a, b, c].map(|good| Arc::clone(&good.image));
        if self.screen.whole_picture && is_cropped(&photos) {
            self.outcome = Some(Outcome {
                problem: Some(CROPPED.to_owned()),
            });
            return None;
        }
        let fit = match phone::solve(self.screen.size_m, &photos) {
            Ok(fit) => fit,
            Err(error) => {
                tracing::info!("the photos give no calibration: {error}");
                self.outcome = Some(Outcome {
                    problem: Some(advice(&error).to_owned()),
                });
                return None;
            }
        };
        for ((slot, photo), picked) in self.photos.iter_mut().zip(&photos).zip(&fit.lights) {
            if let Some((report, _)) = slot {
                report.lights = picked
                    .iter()
                    .flatten()
                    .map(|&light| photo.lights[light].center)
                    .map(|p| [p.x, p.y])
                    .collect();
            }
        }
        self.outcome = Some(Outcome { problem: None });
        let mut reports = self.photos.iter().flatten().map(|p| p.0.clone());
        let photos = images.map(|image| (image, reports.next().expect("there are three")));
        Some(Solved { fit, photos })
    }
}

impl Report {
    fn unusable(place: Place, problem: String, size: (u32, u32)) -> Self {
        Self {
            place,
            problem: Some(problem),
            size,
            screen: None,
            lights: Vec::new(),
        }
    }
}

fn decode(jpeg: &[u8]) -> Result<RgbImage, ImageError> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE_PX);
    limits.max_image_height = Some(MAX_SIDE_PX);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(jpeg), ImageFormat::Jpeg);
    reader.limits(limits);
    Ok(reader.decode()?.into_rgb8())
}

const CROPPED: &str = "The TV cuts off the edges of the picture. In its picture settings, turn on Just Scan, Screen Fit or PC mode, then take all three photos again.";

/// Whether the same side of the picture is cut off in enough of the photos.
fn is_cropped(photos: &[Photo]) -> bool {
    let sides: [fn(&SideSet) -> bool; 4] = [|s| s.top, |s| s.right, |s| s.bottom, |s| s.left];
    sides.iter().any(|side| {
        let cut_off =
            |photo: &&Photo| matches!(&photo.edges, EdgeCheck::Cropped { sides } if side(sides));
        photos.iter().filter(cut_off).count() >= PHOTOS_THAT_SHOW_CROPPING
    })
}

/// What is wrong with taking the photo of `place` at `angle` degrees to the right.
fn side_problem(place: Place, angle: Option<f64>) -> Option<String> {
    let Some(angle) = angle else {
        return Some("Couldn't tell where this photo was taken from. Take it again.".to_owned());
    };
    let seen = if angle <= -MIN_SIDE_DEG {
        Place::Left
    } else if angle >= MIN_SIDE_DEG {
        Place::Right
    } else {
        Place::Middle
    };
    let problem = match (place, seen) {
        _ if angle.abs() > MAX_SIDE_DEG => {
            "This photo is too far to the side. Step back toward the middle, then take it again."
        }
        (Place::Left, Place::Middle) => {
            "This photo is too close to the middle. Step farther to the left, then take it again."
        }
        (Place::Right, Place::Middle) => {
            "This photo is too close to the middle. Step farther to the right, then take it again."
        }
        (Place::Middle, Place::Left | Place::Right) => {
            "This photo is from the side. Stand in front of the screen, then take it again."
        }
        (Place::Left, Place::Right) => "This photo is from the right. Take this one from the left.",
        (Place::Right, Place::Left) => "This photo is from the left. Take this one from the right.",
        _ => return None,
    };
    Some(problem.to_owned())
}

fn lights_problem(lights: usize) -> Option<String> {
    let seen = match lights {
        0 => "Couldn't see any marker lights".to_owned(),
        1 => "Only 1 marker light is visible".to_owned(),
        2..6 => format!("Only {lights} marker lights are visible"),
        _ => return None,
    };
    Some(format!(
        "{seen}. Make sure all six markers are turned on and in the photo, then take it again."
    ))
}

/// What to do about photos that don't fit together.
fn advice(error: &PhoneError) -> &'static str {
    match error {
        PhoneError::Markers { .. } => {
            "Couldn't find the same six markers in all three photos. Take the photo again where a marker has no circle."
        }
        PhoneError::LookAlikes => {
            "Another light near the screen looks like a marker. Turn it off or cover it, then take all three photos again."
        }
        PhoneError::TooClose { .. } => {
            "The photos are too close together. Take the left and right ones again from farther to the side."
        }
        PhoneError::Inconsistent { .. } => {
            "The photos don't fit the screen's size. Check the size on the computer, then take all three photos again."
        }
        PhoneError::Uncertain { .. } => {
            "The markers can't be measured well enough. Step closer so the screen fills the photo, then take all three photos again."
        }
        PhoneError::Placement(_) => {
            "The markers can't be told apart for tracking. Put three in a row above the screen and three below it, then take all three photos again."
        }
        PhoneError::Size => {
            "The screen's size is missing. Enter it on the computer, then start again."
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
