//! Photos from the camera app that the person copied to this computer.
//!
//! Nobody says where each one was taken from, so the photos have to show it. The markers can be
//! chosen on this computer too, because the page on the phone doesn't have these photos.

use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::imageops::{self, FilterType};
use image::{
    DynamicImage, ImageDecoder as _, ImageError, ImageFormat, ImageReader, Limits, RgbImage,
};
use odyssey_autocalib::phone::{self, PhoneError, Photo};

use super::{Capture, Good, Place, Report, corners};
use crate::{MARKERS, Solved};

/// What the person chooses on this computer. Each time brings an
/// [`Event::Checked`](crate::Event::Checked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chosen {
    /// Files with photos of the screen.
    Photos(Vec<PathBuf>),
    /// Which of [`Lights::places`] are the markers.
    Markers([usize; MARKERS]),
}

/// The most photos to choose at once.
const MAX_FILES: usize = 12;
/// More than the photos of any phone take.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_SIDE_PX: u32 = 20_000;
/// A photo of 108 megapixels still fits.
const MAX_IMAGE_BYTES: u64 = 400 * 1024 * 1024;
/// The longer side of a photo in pixels, as the page on the phone sends it. More only takes
/// longer.
const PHOTO_SIDE_PX: u32 = 3200;
/// How far to the side the page asks for, in degrees.
const SIDE_DEG: f64 = 35.0;
/// This far to a side, in degrees, a second photo of the middle was meant for that side.
const MIN_STEP_DEG: f64 = 5.0;

/// What the photos that the person chose on this computer show.
#[derive(Debug, Clone)]
pub struct Checked {
    /// The photos that this computer has now, at most one for each [`Place`].
    pub photos: Vec<Report>,
    /// The files that show no screen or are no photos.
    pub unusable: Vec<Unusable>,
    /// Why three good photos give no calibration and what to do.
    pub problem: Option<String>,
    /// What to choose the markers from, once three photos are good.
    pub lights: Option<Lights>,
    /// The calibration, if the photos give one now.
    pub solved: Option<Box<Solved>>,
}

/// The lights that stay in place near the screen, in the photo from the middle.
#[derive(Debug, Clone)]
pub struct Lights {
    pub photo: Arc<RgbImage>,
    /// The screen's corners in pixels, from its top left, clockwise.
    pub screen: [[f64; 2]; 4],
    /// In pixels: the screen's top row first, each row from the left.
    pub places: Vec<[f64; 2]>,
    /// Which of `places` count as the markers.
    pub chosen: Vec<usize>,
    /// Whether choosing the markers is what is left to do, or saying whether these are the
    /// markers if there are only six.
    pub choose: bool,
}

/// Files that can't be used, all for the same reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unusable {
    pub names: Vec<String>,
    /// What is wrong with them and what to do.
    pub problem: String,
}

/// A photo that shows the screen.
struct Shown {
    photo: Photo,
    image: RgbImage,
    /// How far to the right it was taken, in degrees.
    angle: f64,
}

impl Capture {
    /// Checks the photos at `paths` and keeps each in place of an earlier one from the same
    /// place. Further ones from one place make the calibration more exact.
    pub(crate) fn add_files(&mut self, paths: &[PathBuf]) -> Checked {
        let mut unusable = Vec::new();
        let mut shown = [const { Vec::new() }; 3];
        if paths.len() > MAX_FILES {
            unusable.push(Unusable {
                names: Vec::new(),
                problem: format!("Choose up to {MAX_FILES} photos at once."),
            });
        } else {
            for path in paths {
                match read(path).and_then(|image| self.shown(image)) {
                    Ok(photo) => shown[Place::at(photo.angle) as usize].push(photo),
                    Err(problem) => note(&mut unusable, path, problem),
                }
            }
        }
        let is_new = shown.iter().any(|photos| !photos.is_empty());
        self.move_to_sides(&mut shown);
        for (place, photos) in Place::ALL.into_iter().zip(shown) {
            if let Some(kept) = self.best(place, photos) {
                self.photos[place as usize] = Some(kept);
            }
        }
        let solved = if is_new { self.solve() } else { None };
        self.checked(unusable, solved)
    }

    /// Takes six of [`Lights::places`] as the markers.
    pub(crate) fn choose_here(&mut self, markers: [usize; MARKERS]) -> Checked {
        let solved = self.choose(markers);
        self.checked(Vec::new(), solved)
    }

    /// What there is now, for someone at this computer.
    pub(crate) fn checked(&self, unusable: Vec<Unusable>, solved: Option<Solved>) -> Checked {
        let outcome = self.outcome.as_ref();
        let problem = match &self.refusal {
            // The page draws a circle around each light in every photo. Here there are none.
            Some(PhoneError::Markers { .. }) if outcome.is_some_and(|o| !o.choose) => Some(
                "Couldn't find the same six markers in all three photos. Make sure they are all turned on and nothing hides them, then take the photos again."
                    .to_owned(),
            ),
            _ => outcome.and_then(|o| o.problem.clone()),
        };
        let lights = outcome.zip(self.good()).map(|(outcome, good)| {
            let middle = good[Place::Middle as usize];
            Lights {
                photo: Arc::clone(&middle.image),
                screen: corners(&middle.photo),
                places: outcome.choices.clone(),
                chosen: outcome.chosen.clone(),
                choose: outcome.choose,
            }
        });
        Checked {
            photos: self.progress().photos,
            unusable,
            problem,
            lights: lights.filter(|lights| lights.places.len() >= MARKERS),
            solved: solved.map(Box::new),
        }
    }

    fn shown(&self, image: RgbImage) -> Result<Shown, &'static str> {
        let photo = self.read(&image)?;
        let angle = phone::viewing_angle(self.screen.size_m, &photo)
            .ok_or("Couldn't tell where this photo was taken from. Take it again.")?;
        Ok(Shown {
            photo,
            image,
            angle,
        })
    }

    /// Moves photos from too close to the middle to the side they were meant for, so that the
    /// person learns to step farther. Leaves one in the middle.
    fn move_to_sides(&self, shown: &mut [Vec<Shown>; 3]) {
        for (side, sign) in [(Place::Left, -1.0), (Place::Right, 1.0)] {
            let [_, middle, _] = &*shown;
            let has_middle = middle.len() > 1 || self.has(Place::Middle);
            if !has_middle || self.has(side) || !shown[side as usize].is_empty() {
                continue;
            }
            let step = |photo: &Shown| photo.angle * sign;
            let farthest = (0..middle.len())
                .max_by(|&a, &b| step(&middle[a]).total_cmp(&step(&middle[b])))
                .filter(|&i| step(&middle[i]) >= MIN_STEP_DEG);
            if let Some(i) = farthest {
                let photo = shown[Place::Middle as usize].remove(i);
                shown[side as usize].push(photo);
            }
        }
    }

    fn has(&self, place: Place) -> bool {
        matches!(self.photos[place as usize], Some((_, Some(_))))
    }

    /// The best of `photos` for `place`, together with the others that can be used too. If none
    /// can, says what is wrong with the best one.
    fn best(&self, place: Place, mut photos: Vec<Shown>) -> Option<(Report, Option<Good>)> {
        let asked = match place {
            Place::Left => -SIDE_DEG,
            Place::Middle => 0.0,
            Place::Right => SIDE_DEG,
        };
        let off = |photo: &Shown| (photo.angle - asked).abs();
        photos.sort_by(|a, b| off(a).total_cmp(&off(b)));
        let mut best: Option<(Report, Option<Good>)> = None;
        for Shown { photo, image, .. } in photos {
            let (report, photo) = self.judge(place, photo);
            match (&mut best, photo) {
                (Some((_, Some(good))), Some(photo)) => good.more.push(photo),
                (_, Some(photo)) => {
                    let good = Good {
                        photo,
                        more: Vec::new(),
                        image: Arc::new(image),
                        jpeg: None,
                    };
                    best = Some((report, Some(good)));
                }
                (None, None) => best = Some((report, None)),
                (Some(_), None) => {}
            }
        }
        best
    }
}

fn note(unusable: &mut Vec<Unusable>, path: &Path, problem: &str) {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy().into_owned();
    match unusable.iter_mut().find(|other| other.problem == problem) {
        Some(other) => other.names.push(name),
        None => unusable.push(Unusable {
            names: vec![name],
            problem: problem.to_owned(),
        }),
    }
}

const UNREADABLE: &str = "Couldn't open this file. Copy it to this computer again.";
const NO_PHOTO: &str = "Odyssey can only read photos in JPEG format.";
const HEIC: &str = "Odyssey can't read the HEIC format. On an iPhone, open Settings, Camera, Formats and choose Most Compatible. On another phone, turn off HEIF in the camera app's settings. Then take the photos again.";
const TOO_LARGE: &str = "This photo is too large. Set the camera app to a lower resolution, such as 12 megapixels, then take the photos again.";

/// The photo at `path`, upright and no larger than the page sends it.
fn read(path: &Path) -> Result<RgbImage, &'static str> {
    let mut data = Vec::new();
    let read =
        File::open(path).and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut data));
    if let Err(error) = read {
        tracing::warn!("couldn't open a chosen photo: {error}");
        return Err(UNREADABLE);
    }
    if is_heic(&data) {
        return Err(HEIC);
    }
    if !data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(NO_PHOTO);
    }
    if data.len() as u64 > MAX_FILE_BYTES {
        return Err(TOO_LARGE);
    }
    decode(&data).map_err(|error| {
        tracing::warn!("couldn't read a chosen photo: {error}");
        match error {
            ImageError::Limits(_) => TOO_LARGE,
            _ => UNREADABLE,
        }
    })
}

/// Whether `data` starts like a HEIF file with a still picture.
fn is_heic(data: &[u8]) -> bool {
    let brand = data.get(8..12).filter(|_| data[4..8] == *b"ftyp");
    brand.is_some_and(|brand| {
        [
            b"heic", b"heix", b"heim", b"heis", b"hevc", b"mif1", b"msf1",
        ]
        .iter()
        .any(|heic| brand == *heic)
    })
}

fn decode(jpeg: &[u8]) -> Result<RgbImage, ImageError> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_FILE_SIDE_PX);
    limits.max_image_height = Some(MAX_FILE_SIDE_PX);
    limits.max_alloc = Some(MAX_IMAGE_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder()?;
    limits.reserve(decoder.total_bytes())?;
    // Phones often save a photo the way the sensor sees it, with a note on how to turn it.
    let orientation = decoder.orientation()?;
    let image = DynamicImage::from_decoder(decoder)?.into_rgb8();
    let (width, height) = image.dimensions();
    let longer = width.max(height);
    let small = if longer > PHOTO_SIDE_PX {
        let scaled = |side: u32| {
            let side = f64::from(side) * f64::from(PHOTO_SIDE_PX) / f64::from(longer);
            (side.round() as u32).max(1)
        };
        imageops::resize(&image, scaled(width), scaled(height), FilterType::Triangle)
    } else {
        image
    };
    let mut upright = DynamicImage::ImageRgb8(small);
    upright.apply_orientation(orientation);
    Ok(upright.into_rgb8())
}

#[cfg(test)]
pub(crate) mod tests;
