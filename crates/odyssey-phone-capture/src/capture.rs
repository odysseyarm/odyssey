//! The three photos: what each one shows, and what they give together.

use std::sync::Arc;

use bytes::Bytes;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageError, ImageFormat, ImageReader, Limits, RgbImage};
use nalgebra::Point2;
use odyssey_autocalib::pattern::{DetectFailure, EdgeCheck, SideSet};
use odyssey_autocalib::phone::{self, Held, MarkerLight, PhoneError, PhoneFit, Photo, Survey};
use serde::{Deserialize, Serialize};

use crate::live::{Live, Look};
use crate::{MARKERS, Screen, Solved, Target};

#[cfg(feature = "server")]
pub(crate) mod files;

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
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Left,
    Middle,
    Right,
}

impl Place {
    const ALL: [Self; 3] = [Self::Left, Self::Middle, Self::Right];

    /// The place of a photo that was taken `degrees` to the right.
    fn at(degrees: f64) -> Self {
        if degrees <= -MIN_SIDE_DEG {
            Self::Left
        } else if degrees >= MIN_SIDE_DEG {
            Self::Right
        } else {
            Self::Middle
        }
    }
}

/// A picture from the phone's camera.
#[derive(Debug, Clone)]
pub struct Taken {
    pub image: RgbImage,
    /// How the phone was held, if its motion sensor says so.
    pub held: Option<Held>,
}

impl From<RgbImage> for Taken {
    fn from(image: RgbImage) -> Self {
        Self { image, held: None }
    }
}

/// What one photo shows, for the page to draw over it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Progress {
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
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Outcome {
    /// Why the photos give no calibration and what to do, or `None` if they do.
    pub problem: Option<String>,
    /// Lights in the photo from the middle that stay in place, in pixels: the screen's top row
    /// first, each row from the left. Six of them can be chosen as the markers.
    pub choices: Vec<[f64; 2]>,
    /// Which of `choices` count as the markers.
    pub chosen: Vec<usize>,
    /// Whether choosing the markers is what is left to do. With only six `choices`, all of them
    /// are chosen, and the person only has to say whether they are the markers.
    pub choose: bool,
    /// Whether there is a calibration that counts the screen as upright, because the photos don't
    /// say how it leans.
    pub assumes_straight: bool,
}

/// A photo that can be used.
struct Good {
    photo: Photo,
    /// What further pictures from the same place show, if they can be used too.
    more: Vec<Photo>,
    image: Arc<RgbImage>,
    /// The photo as it arrived, if it did.
    #[cfg_attr(
        not(feature = "server"),
        expect(dead_code, reason = "only the computer keeps it")
    )]
    jpeg: Option<Bytes>,
}

/// What three good photos show together.
struct Together {
    survey: Survey,
    /// Which light of the survey each choice is.
    choices: Vec<usize>,
}

pub(crate) struct Capture {
    screen: Screen,
    photos: [Option<(Report, Option<Good>)>; 3],
    together: Option<Together>,
    outcome: Option<Outcome>,
    /// Why three good photos give no calibration.
    refusal: Option<PhoneError>,
    live: Live,
}

impl Capture {
    pub(crate) fn new(screen: Screen) -> Self {
        Self {
            screen,
            photos: [None, None, None],
            together: None,
            outcome: None,
            refusal: None,
            live: Live::default(),
        }
    }

    pub(crate) fn progress(&self) -> Progress {
        Progress {
            photos: self.photos.iter().flatten().map(|p| p.0.clone()).collect(),
            result: self.outcome.clone(),
        }
    }

    /// The photo from `place`, if it can be used. The page asks for it when the phone reloads it.
    #[cfg_attr(
        not(feature = "server"),
        expect(dead_code, reason = "for the computer's own page")
    )]
    pub(crate) fn jpeg(&self, place: Place) -> Option<Bytes> {
        let (_, good) = self.photos[place as usize].as_ref()?;
        let good = good.as_ref()?;
        good.jpeg.clone().or_else(|| encode(&good.image))
    }

    /// Looks at one picture of a live camera, and says what to do for a photo that is still
    /// missing. `again` says that it is the last one in more detail, see [`Look::closer`].
    pub(crate) fn look(&mut self, image: &RgbImage, again: bool) -> Look {
        let photos = &self.photos;
        let missing = Place::ALL
            .into_iter()
            .filter(|place| !matches!(photos[*place as usize], Some((_, Some(_)))));
        self.live.look(&self.screen, image, again, missing)
    }

    /// Drops the photo from `place`, to take it again.
    pub(crate) fn forget(&mut self, place: Place) {
        self.photos[place as usize] = None;
        self.solve();
    }

    /// Checks a photo in JPEG format and keeps it in place of an earlier one from the same
    /// `place`. Returns the calibration once the photos give one.
    #[cfg_attr(
        not(feature = "server"),
        expect(dead_code, reason = "a browser decodes photos itself")
    )]
    pub(crate) fn add(&mut self, place: Place, jpeg: Bytes) -> (Report, Option<Solved>) {
        match decode(&jpeg) {
            Ok(image) => self.add_image(place, image.into(), &[], Some(jpeg)),
            Err(error) => {
                tracing::warn!("a photo from the phone can't be read: {error}");
                let problem = "Couldn't read this photo. Take it again.".to_owned();
                self.keep(place, Report::unusable(place, problem, (0, 0)), None)
            }
        }
    }

    /// Like [`Capture::add`] for a photo that is decoded already. `more` are pictures taken right
    /// after it, which make the calibration more exact.
    pub(crate) fn add_image(
        &mut self,
        place: Place,
        taken: Taken,
        more: &[Taken],
        jpeg: Option<Bytes>,
    ) -> (Report, Option<Solved>) {
        let (report, photo) = self.check(place, &taken);
        let good = photo.map(|photo| Good {
            photo,
            more: more
                .iter()
                .filter_map(|taken| self.check(place, taken).1)
                .collect(),
            image: Arc::new(taken.image),
            jpeg,
        });
        self.keep(place, report, good)
    }

    fn keep(
        &mut self,
        place: Place,
        report: Report,
        good: Option<Good>,
    ) -> (Report, Option<Solved>) {
        self.photos[place as usize] = Some((report, good));
        let solved = self.solve();
        let report = self.photos[place as usize].as_ref().map(|p| p.0.clone());
        (report.expect("the photo was just stored"), solved)
    }

    fn check(&self, place: Place, taken: &Taken) -> (Report, Option<Photo>) {
        let Taken { image, held } = taken;
        match self.read(image) {
            Ok(photo) => self.judge(
                place,
                Photo {
                    held: *held,
                    ..photo
                },
            ),
            Err(problem) => {
                let report = Report::unusable(place, problem.to_owned(), image.dimensions());
                (report, None)
            }
        }
    }

    /// Finds the screen and the lights around it, or says what is wrong with the photo.
    fn read(&self, image: &RgbImage) -> Result<Photo, &'static str> {
        let Screen {
            size_m, pattern, ..
        } = &self.screen;
        phone::read_photo(pattern, image, size_m[1]).map_err(|failure| {
            tracing::info!("no screen in a photo: {failure}");
            match failure {
                DetectFailure::NoDots { .. } => {
                    "Couldn't find the dots. Fit the whole screen in the photo and hold the phone still, then take it again."
                }
                DetectFailure::NoGrid { .. } => {
                    "Couldn't see all of the dots. Make sure nothing covers the screen or reflects in it, then take the photo again."
                }
            }
        })
    }

    /// Whether `photo` can be the one from `place`. Returns it if so.
    fn judge(&self, place: Place, photo: Photo) -> (Report, Option<Photo>) {
        let point = |p: &Point2<f64>| [p.x, p.y];
        let side = side_problem(place, phone::viewing_angle(self.screen.size_m, &photo));
        // Circles help only when the lights are the problem.
        let lights = if side.is_none() { &*photo.lights } else { &[] };
        let problem = side.or_else(|| lights_problem(photo.lights.len()));
        let report = Report {
            place,
            problem,
            size: photo.size_px,
            screen: Some(corners(&photo)),
            lights: lights.iter().map(|l| point(&l.center)).collect(),
        };
        let photo = report.problem.is_none().then_some(photo);
        (report, photo)
    }

    /// Puts the photos together once all three are good.
    fn solve(&mut self) -> Option<Solved> {
        self.outcome = None;
        self.refusal = None;
        self.together = None;
        // An earlier result left only the picked lights.
        for (report, good) in self.photos.iter_mut().flatten() {
            if let Some(good) = good {
                let lights = good.photo.lights.iter();
                report.lights = lights.map(|l| [l.center.x, l.center.y]).collect();
            }
        }
        let good = self.good()?;
        let mut photos = good.map(|good| good.photo.clone());
        let images = good.map(|good| &*good.image);
        let more: Vec<(usize, Photo)> = good
            .iter()
            .enumerate()
            .flat_map(|(place, good)| good.more.iter().map(move |photo| (place, photo.clone())))
            .collect();
        if self.screen.whole_picture && is_cropped(&photos) {
            self.outcome = Some(Outcome::problem(CROPPED));
            return None;
        }
        let Target { size_m, picture } = self.screen.target();
        let aspect = self.screen.pattern.aspect();
        let survey = Survey::looking_closer(size_m, picture, aspect, &mut photos, &images, &more);
        let survey = match survey {
            Ok(survey) => survey,
            Err(error) => {
                self.refuse(error);
                return None;
            }
        };
        let found = survey.markers();
        let choices = choices(&survey, &photos[Place::Middle as usize]);
        self.together = Some(Together { survey, choices });
        for (slot, photo) in self.photos.iter_mut().zip(photos) {
            if let Some((_, Some(good))) = slot {
                good.photo = photo;
            }
        }
        match found {
            Ok(markers) => self.measure(markers),
            Err(error) => {
                self.refuse(error);
                None
            }
        }
    }

    /// Takes six of [`Outcome::choices`] as the markers. Returns the calibration if they give
    /// one, and `None` too if there is nothing to choose from.
    pub(crate) fn choose(&mut self, chosen: [usize; MARKERS]) -> Option<Solved> {
        let choices = &self.together.as_ref()?.choices;
        let markers = chosen.map(|i| choices.get(i).copied());
        if markers.contains(&None) {
            return None;
        }
        let markers = markers.map(|marker| marker.expect("checked above"));
        let solved = self.measure(markers);
        if solved.is_none() {
            // One of the six may not be a marker, so leave the choice open if there are others.
            let outcome = self.outcome(Some(WRONG_CHOICE.to_owned()), &markers);
            self.outcome = Some(Outcome {
                choose: outcome.choices.len() > MARKERS,
                ..outcome
            });
        }
        solved
    }

    fn measure(&mut self, markers: [usize; MARKERS]) -> Option<Solved> {
        match self.together.as_ref()?.survey.measure(markers) {
            Ok(fit) => {
                self.refusal = None;
                self.outcome = Some(Outcome {
                    assumes_straight: fit.down.is_none(),
                    ..self.outcome(None, &markers)
                });
                self.solved(&fit)
            }
            Err(error) => {
                self.refuse(error);
                None
            }
        }
    }

    fn solved(&mut self, fit: &PhoneFit) -> Option<Solved> {
        let good = self.good()?;
        let picked: Vec<Vec<[f64; 2]>> = good
            .iter()
            .zip(&fit.lights)
            .map(|(good, lights)| {
                let light = |&i: &usize| good.photo.lights[i].center;
                let centers = lights.iter().flatten().map(light);
                centers.map(|p| [p.x, p.y]).collect()
            })
            .collect();
        let image = Arc::clone(&good[Place::Middle as usize].image);
        for (slot, lights) in self.photos.iter_mut().zip(picked) {
            if let Some((report, _)) = slot {
                report.lights = lights;
            }
        }
        let (report, _) = self.photos[Place::Middle as usize].as_ref()?;
        Some(Solved::new(fit, (image, report.clone())))
    }

    /// The three photos, once all are good.
    fn good(&self) -> Option<[&Good; 3]> {
        match &self.photos {
            [
                Some((_, Some(left))),
                Some((_, Some(middle))),
                Some((_, Some(right))),
            ] => Some([left, middle, right]),
            _ => None,
        }
    }

    fn refuse(&mut self, error: PhoneError) {
        tracing::info!("the photos give no calibration: {error}");
        let mut outcome = self.outcome(Some(advice(&error)), &[]);
        let unclear = matches!(
            error,
            PhoneError::Markers { .. } | PhoneError::LookAlikes | PhoneError::Hidden { .. }
        );
        let only_six = outcome.choices.len() == MARKERS;
        let likely = self.likely_markers();
        // With only six there is nothing to choose, just a question to answer.
        if unclear && (outcome.choices.len() > MARKERS || (only_six && self.all_may_be_markers())) {
            outcome.choose = true;
            if only_six {
                outcome.chosen = (0..MARKERS).collect();
            } else if let Some(six) = likely {
                outcome.chosen = self.outcome(None, &six).chosen;
            }
            outcome.problem = Some(match (hidden_place(&error), only_six) {
                (Some(place), true) => format!(
                    "A marker may be hidden in the photo from {place}, with another light in its place. If a circle isn't on a marker, take that photo again."
                ),
                // Another photo would show the same if that light is no marker at all.
                (Some(place), false) if likely.is_some() => format!(
                    "Check the six selected lights. If they are the markers, use them. If one isn't, a marker may be hidden in the photo from {place}. Take that photo again."
                ),
                (Some(place), false) => format!(
                    "A marker may be hidden in the photo from {place}. Take that photo again, or choose the six markers."
                ),
                (None, true) => ONE_DIFFERS.to_owned(),
                (None, false) => CHOOSE.to_owned(),
            });
        }
        self.outcome = Some(outcome);
        self.refusal = Some(error);
    }

    /// The six that give a calibration if no marker is hidden after all.
    fn likely_markers(&self) -> Option<[usize; MARKERS]> {
        let survey = &self.together.as_ref()?.survey;
        let six = survey.likely_markers()?;
        survey.measure(six).is_ok().then_some(six)
    }

    /// Whether there are six choices of one color that give a calibration.
    fn all_may_be_markers(&self) -> bool {
        self.together.as_ref().is_some_and(|together| {
            let all = <[usize; MARKERS]>::try_from(together.choices.as_slice());
            together.survey.one_color() && all.is_ok_and(|all| together.survey.measure(all).is_ok())
        })
    }

    fn outcome(&self, problem: Option<String>, markers: &[usize]) -> Outcome {
        let mut outcome = Outcome {
            problem,
            choices: Vec::new(),
            chosen: Vec::new(),
            choose: false,
            assumes_straight: false,
        };
        let middle = self.good().map(|good| &good[Place::Middle as usize].photo);
        if let (Some(together), Some(photo)) = (&self.together, middle) {
            for (i, choice) in together.choices.iter().enumerate() {
                let light = light_in(&together.survey, Place::Middle, *choice, photo);
                outcome
                    .choices
                    .extend(light.map(|l| [l.center.x, l.center.y]));
                if markers.contains(choice) {
                    outcome.chosen.push(i);
                }
            }
        }
        outcome
    }
}

/// What `photo`, the one from `place`, shows of `light` of the survey.
fn light_in(survey: &Survey, place: Place, light: usize, photo: &Photo) -> Option<MarkerLight> {
    let light = survey.lights().nth(light)?[place as usize]?;
    Some(photo.lights[light])
}

/// The screen's corners in `photo` from its top left, clockwise, in pixels.
fn corners(photo: &Photo) -> [[f64; 2]; 4] {
    photo.screen.quad_px.each_ref().map(|p| [p.x, p.y])
}

/// The lights of `survey` in the order of [`Outcome::choices`]. It goes by their places on the
/// screen, because a photo from a phone that is held sideways can be turned.
fn choices(survey: &Survey, middle: &Photo) -> Vec<usize> {
    let mut choices: Vec<(usize, Point2<f64>)> = (0..survey.lights().len())
        .filter_map(|light| {
            Some((
                light,
                light_in(survey, Place::Middle, light, middle)?.on_screen,
            ))
        })
        .collect();
    choices.sort_by(|(_, a), (_, b)| {
        let is_low = |p: &Point2<f64>| p.y > 0.5;
        is_low(a).cmp(&is_low(b)).then(a.x.total_cmp(&b.x))
    });
    choices.into_iter().map(|(light, _)| light).collect()
}

impl Outcome {
    fn problem(problem: &str) -> Self {
        Self {
            problem: Some(problem.to_owned()),
            choices: Vec::new(),
            chosen: Vec::new(),
            choose: false,
            assumes_straight: false,
        }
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

pub(crate) fn decode(jpeg: &[u8]) -> Result<RgbImage, ImageError> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE_PX);
    limits.max_image_height = Some(MAX_SIDE_PX);
    let mut reader = ImageReader::with_format(std::io::Cursor::new(jpeg), ImageFormat::Jpeg);
    reader.limits(limits);
    Ok(reader.decode()?.into_rgb8())
}

fn encode(image: &RgbImage) -> Option<Bytes> {
    let mut jpeg = Vec::new();
    let encoded = JpegEncoder::new_with_quality(&mut jpeg, 92).encode_image(image);
    encoded.ok().map(|()| jpeg.into())
}

const CHOOSE: &str = "Another light near the screen looks like a marker. Choose the six markers.";
const ONE_DIFFERS: &str = "One of these lights looks different from the others. If a circle isn't on a marker, make sure all six markers are turned on, then take the photos again.";
const WRONG_CHOICE: &str = "These six lights don't fit together. Check that each one is a marker. If they all are, take the photos again from closer.";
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
    let problem = match (place, Place::at(angle)) {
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

/// Where the photo that may miss a marker was taken from, in words.
fn hidden_place(error: &PhoneError) -> Option<&'static str> {
    match error {
        PhoneError::Hidden { photo } => {
            ["the left", "the middle", "the right"].get(*photo).copied()
        }
        _ => None,
    }
}

/// What to do about photos that don't fit together.
fn advice(error: &PhoneError) -> String {
    let advice = match error {
        PhoneError::Markers { .. } => {
            "Couldn't find the same six markers in all three photos. Take the photo again where a marker has no circle."
        }
        PhoneError::Hidden { .. } => {
            let place = hidden_place(error).unwrap_or("one side");
            return format!(
                "A marker is missing in the photo from {place}. Make sure nothing hides it, then take that photo again."
            );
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
        PhoneError::Folded => {
            "The dots don't fit one picture. Make sure nothing covers the screen or reflects in it, then take all three photos again."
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
    };
    advice.to_owned()
}

#[cfg(test)]
pub(crate) mod tests;
