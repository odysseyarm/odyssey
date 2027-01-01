//! Fits the phone's lens, where each photo was taken from, and the markers' positions to
//! everything the photos show at once.
//!
//! The picture's size is known, so its dots are the ruler:
//!
//! 1. The dots alone fix the lens and the camera positions. A few badly placed dots have little
//!    say, because their pull stops growing with their distance. A projected picture can be
//!    crooked and its screen can have waves, so there each dot's place is an unknown too.
//! 2. Lights in different photos are the same light if the rays toward them meet in one point.
//!    That drops reflections, which move with the phone, and lamps behind the screen.
//! 3. Six of those points are the markers. They all look the same, which tells them from a
//!    standby light.
//! 4. Dots and markers are fitted together, which also gives the markers' expected error.
//!
//! Every step that finds too little or too much evidence is an error, so a doubtful
//! calibration is never returned.

use std::collections::BTreeSet;

use image::RgbImage;
use nalgebra::{DVector, Matrix3, Point3, UnitQuaternion, Vector2, Vector3};
use odyssey_common::{MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration, ScreenSurface};

use super::{Held, Photo, held, nominal_intrinsics};
use crate::pattern::Picture;
use crate::placement::{Circle, PlacementError, tracker_order};
use crate::surface;
use crate::views::{Fit, LensRange, Shown, View, dots_in, spread_deg};

/// The most a light may miss the point its rays meet in, as a share of the photo's longer side.
/// This allows for a light that seems to move inside its housing when seen from the side.
const LIGHT_MISS: f64 = 0.0015;
/// How far in front of or behind the glass a marker may sit, in meters.
pub const MAX_DEPTH_M: f64 = 0.06;
/// How far apart a light may appear on the glass in two photos, in meters. Only saves work:
/// farther apart, the light would be beyond [`MAX_DEPTH_M`].
const MAX_SHIFT_M: f64 = 0.3;
/// With this many photos or more, a marker may be missing from one of them.
const PHOTOS_TO_MISS_ONE: usize = 4;

/// Expected difference between the markers' [`MarkerLight::flux`]: LEDs differ and shine less
/// to the side.
const FLUX_SD: f64 = 0.35;
/// Expected difference between the markers' [`MarkerLight::tint`], and what a strong tint adds to
/// it as a share of the tint. How much of the color an overexposed photo keeps varies.
const TINT_SD: f64 = 0.02;
const TINT_SD_SHARE: f64 = 0.25;
/// The most six markers may differ, as the sum of their squared differences in units of what is
/// expected. The expected ones are generous, so six real markers come to about 7.
const MAX_DIFFERENCE: f64 = 20.0;
/// How much more the next best six must differ. Closer than this, chance could decide.
const MIN_LEAD: f64 = 8.0;

/// The least angle between the two places that are farthest apart, seen from the screen, in
/// degrees. Rays that meet at a smaller angle don't fix a marker's depth.
const MIN_SPREAD_DEG: f64 = 20.0;
/// The largest [`PhoneFit::error_m`] that is still a calibration, in meters.
///
/// A flat picture tells where everything is and how big, and a marker's error is one against it. A
/// projected picture is measured together with the markers and can't be as exact, because a lens
/// that sits a little off its middle makes a picture look crooked. How all of it lies and how big
/// it is then depends on the size that was typed in. That doesn't count as an error: a tracker
/// works out its own place from the markers, so it moves no aim.
pub const fn max_error_m(picture: Picture) -> f64 {
    match picture {
        Picture::Flat => 0.004,
        Picture::Projected => 0.01,
    }
}

/// The most the dots may typically miss their fitted positions, as a share of the photo's longer
/// side. More means the screen isn't flat or a photo shows something else.
const MAX_DOT_SD: f64 = 0.0008;
/// Expected error of a dot's center in pixels. Raised to what the photos show if that is more.
const DOT_SD_PX: f64 = 0.25;

/// A phone's lens is unknown apart from what is typical. It refocuses for each photo, and
/// stabilization moves the image center.
const LENS: LensRange = LensRange {
    focal: 0.15,
    distortion: 0.1,
    center: 0.006,
    refocus: 0.01,
    stabilized: 0.012,
};

/// Why photos could not be turned into a calibration. The messages are for logs.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PhoneError {
    #[error("the screen's size is not a positive number")]
    Size,
    #[error("found {found} lights that stay in place around the screen, need 6")]
    Markers { found: usize },
    #[error("other lights around the screen look like markers")]
    LookAlikes,
    /// `photo` is its index among the photos.
    #[error("photo {photo} may not show one of the markers")]
    Hidden { photo: usize },
    #[error("the photos are only {degrees:.0} degrees apart")]
    TooClose { degrees: f64 },
    #[error("the photos don't fit one screen, its dots are {miss_px:.1} px off")]
    Inconsistent { miss_px: f64 },
    #[error("the dots give no picture without folds")]
    Folded,
    #[error("a marker could be {:.0} mm off", error_m * 1e3)]
    Uncertain { error_m: f64 },
    #[error("the six markers cannot be told apart for tracking: {0}")]
    Placement(#[from] PlacementError),
}

/// A screen measured from phone photos.
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneFit {
    /// Width and height of the picture in meters, as given.
    pub size_m: [f64; 2],
    /// Marker positions in meters in the order of `ScreenCalibration::object_points`: x to
    /// the right and y down from the screen's top left corner, z away from the viewer.
    pub markers_m: [Point3<f64>; MARKER_PATTERN_LEN],
    /// Which light of each photo each marker is, as an index into [`Photo::lights`], in the order
    /// of `markers_m`. A photo may miss one.
    pub lights: Vec<[Option<usize>; MARKER_PATTERN_LEN]>,
    /// See [`crate::session::Review::seed_circle`].
    pub seed_circle: Option<Circle>,
    /// The measured shape of a projected picture. `None` for a flat one.
    pub surface: Option<ScreenSurface>,
    /// Expected error of the least certain marker's position in meters, one standard deviation.
    /// For a projected picture, only the shape that the markers make counts, see
    /// [`max_error_m`].
    pub error_m: f64,
    /// Root-mean-square distance between what the photos show and the fit, in pixels.
    pub rms_px: f64,
    /// Angle between the two places that are farthest apart, seen from the screen, in degrees.
    pub spread_deg: f64,
    /// Which way is down in the frame of `markers_m`. `None` if no photo knows how the phone was
    /// held, or if what they say makes no sense.
    pub down: Option<Vector3<f64>>,
}

impl PhoneFit {
    /// The calibration to save.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        let surface = self.surface.clone();
        calibration(self.size_m, &self.markers_m, surface, self.down.as_ref())
    }
}

/// The calibration of a screen with a picture `size_m` meters wide and high.
///
/// `markers_m` are in the order of [`PhoneFit::markers_m`]. The picture is flat without a
/// `surface`, and the screen counts as upright without [`down`](PhoneFit::down).
pub fn calibration(
    size_m: [f64; 2],
    markers_m: &[Point3<f64>; MARKER_PATTERN_LEN],
    surface: Option<ScreenSurface>,
    down: Option<&Vector3<f64>>,
) -> ScreenCalibration<f32> {
    let [width, height] = size_m;
    let rectangle = Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0));
    let homography = surface.as_ref().and_then(surface::planar_fit);
    ScreenCalibration {
        marker_power: MarkerPower::default(),
        rotation: down
            .map_or_else(UnitQuaternion::identity, held::upright)
            .cast(),
        homography: homography.unwrap_or(rectangle).cast(),
        object_points: markers_m.map(nalgebra::OPoint::cast),
        surface,
    }
}

/// Measures the markers of a screen `size_m` meters wide and high from `photos`.
///
/// All photos must be from the same camera, in different places. For a projected picture,
/// `size_m` is about its size, and its shape is measured too.
///
/// # Errors
///
/// Returns [`PhoneError`] when the size is unusable, when the photos were taken too close
/// together or don't fit one screen, when they don't show exactly six markers, or when
/// the result would not be accurate enough.
pub fn solve(size_m: [f64; 2], picture: Picture, photos: &[Photo]) -> Result<PhoneFit, PhoneError> {
    let survey = Survey::new(size_m, picture, photos, &[])?;
    survey.measure(survey.markers()?)
}

/// What photos of one screen show together, before six of the lights are taken for the markers.
///
/// Usually [`solve`] is enough. When another light looks like a marker, a person can pick the
/// six from [`Survey::lights`] instead.
#[derive(Debug, Clone)]
pub struct Survey {
    size_m: [f64; 2],
    picture: Picture,
    /// How many photos there are without the further ones from the same places.
    photos: usize,
    /// How the phone was held for each view of `fit`.
    held: Vec<Option<Held>>,
    fit: Fit,
    cameras: DVector<f64>,
    points: Vec<tracks::MeetingPoint>,
    /// The six that [`tracks::six_alike`] finds among `points`.
    six: Result<[usize; MARKER_PATTERN_LEN], PhoneError>,
    /// The same, also when one of them may be another light that took a hidden marker's place.
    likely: Option<[usize; MARKER_PATTERN_LEN]>,
    /// The markers that one of the photos may miss.
    hidden: Vec<tracks::Hidden>,
    one_color: bool,
    spread_deg: f64,
}

impl Survey {
    /// Finds where the photos were taken from and which lights stay in place near the glass.
    ///
    /// `more` are further photos, each with the index of the one in `photos` that was taken from
    /// the same place. Stabilization shifts each photo a little differently, so together they
    /// show better where the middle of the lens is. They only make the result more exact:
    /// everything that is an index of a photo is one of `photos`.
    ///
    /// # Errors
    ///
    /// Returns [`PhoneError`] when the size is unusable, or when the photos were taken too close
    /// together or don't fit one screen with such a `picture`.
    pub fn new(
        size_m: [f64; 2],
        picture: Picture,
        photos: &[Photo],
        more: &[(usize, Photo)],
    ) -> Result<Self, PhoneError> {
        if !size_m.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(PhoneError::Size);
        }
        let unreadable = PhoneError::Inconsistent {
            miss_px: f64::INFINITY,
        };
        let all: Vec<(usize, &Photo)> = photos
            .iter()
            .enumerate()
            .chain(more.iter().map(|(place, photo)| (*place, photo)))
            .collect();
        let from = |place: usize| all.iter().filter(|(other, _)| *other == place).count();
        let views: Vec<View> = all
            .iter()
            .map(|&(place, photo)| {
                let mut view = view(size_m, photo)?;
                view.from_here = from(place);
                Some(view)
            })
            .collect::<Option<_>>()
            .ok_or(unreadable)?;
        let spread_deg = spread_deg(size_m, &views);
        if spread_deg < MIN_SPREAD_DEG {
            return Err(PhoneError::TooClose {
                degrees: spread_deg,
            });
        }

        let mut fit = Fit {
            dots: dots_in(
                size_m,
                all.iter()
                    .map(|&(place, photo)| (place, &*photo.screen.correspondences)),
            ),
            views,
            free_dots: picture == Picture::Projected,
            size_m,
            markers: Vec::new(),
            lens: LENS,
            dot_sd: DOT_SD_PX,
        };
        let cameras = fit.run();
        let miss_px = fit.typical_dot_miss(&cameras);
        let long_sides = all.iter().map(|(_, photo)| long_side(photo));
        let long_side = long_sides.fold(f64::INFINITY, f64::min);
        // Comparisons with NaN are false, so a miss that is not a number fails too.
        let fits = miss_px <= MAX_DOT_SD * long_side;
        if !fits {
            return Err(PhoneError::Inconsistent { miss_px });
        }
        fit.dot_sd = miss_px.max(DOT_SD_PX);

        let mut points = tracks::meeting_points(photos, &fit, &cameras, size_m[1]);
        for (index, (_, photo)) in all.iter().enumerate().skip(photos.len()) {
            let camera = fit.camera(index, &cameras);
            for point in &mut points {
                point.look_in(photo, &camera);
            }
        }
        let alike = tracks::six_alike(photos, &points);
        let hidden = match &alike {
            Ok(_) | Err(PhoneError::Markers { .. }) => {
                let six = alike.as_ref().ok();
                tracks::hidden(photos, &fit, &cameras, size_m[1], &points, six)
            }
            Err(_) => Vec::new(),
        };
        let likely = alike.as_ref().ok().copied();
        let unlike_in = || tracks::unlike_in(photos, &points, likely.as_ref()?);
        let hidden_in = hidden.first().map(|hidden| hidden.photo).or_else(unlike_in);
        let six = hidden_in.map_or(alike, |photo| Err(PhoneError::Hidden { photo }));
        let one_color = tracks::one_color(photos, &points);
        Ok(Self {
            size_m,
            picture,
            photos: photos.len(),
            held: all.iter().map(|(_, photo)| photo.held).collect(),
            one_color,
            fit,
            cameras,
            points,
            six,
            likely,
            hidden,
            spread_deg,
        })
    }

    /// Like [`Survey::new`], and if one of `photos` may miss a marker, looks for it again where the
    /// others show that it has to be.
    ///
    /// In a bright room, a marker may differ from what is around it only in color, as many other
    /// things do. At the place where it has to be, that is enough. `images` are the photos
    /// themselves. A marker that is found this way is added to the lights of its photo.
    ///
    /// # Errors
    ///
    /// Like [`Survey::new`].
    pub fn looking_closer(
        size_m: [f64; 2],
        picture: Picture,
        aspect: f64,
        photos: &mut [Photo],
        images: &[&RgbImage],
        more: &[(usize, Photo)],
    ) -> Result<Self, PhoneError> {
        let survey = Self::new(size_m, picture, photos, more)?;
        let mut closer = photos.to_vec();
        let mut latest = survey.clone();
        // Each marker that is found can show where another one has to be.
        for _ in 0..MARKER_PATTERN_LEN {
            let mut found = false;
            for hidden in &latest.hidden {
                let (photo, image) = (&mut closer[hidden.photo], images[hidden.photo]);
                let reach = LIGHT_MISS * long_side(photo);
                found |= photo.look_closer(aspect, size_m[1], image, hidden.expected, reach);
            }
            if !found {
                break;
            }
            latest = Self::new(size_m, picture, &closer, more)?;
            if latest.six.is_ok() {
                photos.clone_from_slice(&closer);
                return Ok(latest);
            }
        }
        Ok(survey)
    }

    /// The lights that stay in place near the glass: which light of each photo each one is, as an
    /// index into [`Photo::lights`].
    pub fn lights(&self) -> impl ExactSizeIterator<Item = &[Option<usize>]> {
        self.points.iter().map(|point| &*point.lights)
    }

    /// Whether [`Survey::lights`] all have about the same color, as the markers do. Which color
    /// that is depends on the phone: its filter lets through a different part of their light.
    pub fn one_color(&self) -> bool {
        self.one_color
    }

    /// The six of [`Survey::lights`] that are the markers, because they look alike and nothing
    /// else does.
    ///
    /// # Errors
    ///
    /// Returns [`PhoneError::Markers`], [`PhoneError::LookAlikes`] or [`PhoneError::Hidden`] when
    /// there is no clear answer.
    pub fn markers(&self) -> Result<[usize; MARKER_PATTERN_LEN], PhoneError> {
        self.six.clone()
    }

    /// The six that [`Survey::markers`] would be if no marker were hidden. One of them may be
    /// another light, so a person has to check them.
    pub fn likely_markers(&self) -> Option<[usize; MARKER_PATTERN_LEN]> {
        self.likely
    }

    /// Measures `markers`, six different ones of [`Survey::lights`].
    ///
    /// # Errors
    ///
    /// Returns [`PhoneError`] when these are not six of the lights, can't be told apart for
    /// tracking, or would not be accurate enough.
    pub fn measure(&self, markers: [usize; MARKER_PATTERN_LEN]) -> Result<PhoneFit, PhoneError> {
        let distinct: BTreeSet<usize> = markers.into_iter().collect();
        if distinct.len() < MARKER_PATTERN_LEN || distinct.last() >= Some(&self.points.len()) {
            return Err(PhoneError::Markers {
                found: distinct.len().min(MARKER_PATTERN_LEN - 1),
            });
        }
        let mut fit = self.fit.clone();
        fit.markers = markers.map(|i| self.points[i].marker()).into();
        let start = self.cameras.clone().resize_vertically(fit.unknowns(), 0.0);
        let unknowns = fit.run_from(start);

        let error_m = fit.marker_error(&unknowns);
        let accurate = error_m <= max_error_m(self.picture);
        if !accurate {
            return Err(PhoneError::Uncertain { error_m });
        }
        let places = fit.marker_places(&unknowns);
        let places: [Point3<f64>; MARKER_PATTERN_LEN] = std::array::from_fn(|i| places[i]);
        let order = tracker_order(&places.map(|m| m.xy()))?;
        let surface = fit
            .free_dots
            .then(|| {
                let dots = fit.measured_dots(&unknowns);
                surface::through(&dots, self.size_m[0] / self.size_m[1])
                    .filter(|surface| surface.validate().is_ok())
                    .ok_or(PhoneError::Folded)
            })
            .transpose()?;
        let misses = fit.misses(&unknowns);
        let squares: f64 = misses.iter().map(Vector2::norm_squared).sum();
        let held = self.held.iter().enumerate().filter_map(|(index, held)| {
            Some((fit.camera(index, &unknowns).pose.rotation, (*held)?))
        });
        Ok(PhoneFit {
            size_m: self.size_m,
            markers_m: order.order.map(|i| places[i]),
            lights: (0..self.photos)
                .map(|photo| order.order.map(|i| self.points[markers[i]].lights[photo]))
                .collect(),
            seed_circle: order.seed_circle,
            surface,
            error_m,
            rms_px: (squares / misses.len() as f64).sqrt(),
            spread_deg: self.spread_deg,
            down: held::down(held),
        })
    }
}

/// How far to the side of the screen's middle `photo` was taken from, in degrees.
///
/// 0 is straight in front and positive is to the right. This is good to a few degrees, because
/// one photo can't measure the lens. `None` if the photo's screen makes no sense.
pub fn viewing_angle(size_m: [f64; 2], photo: &Photo) -> Option<f64> {
    view(size_m, photo)?.pose.side_deg(size_m)
}

fn view(size_m: [f64; 2], photo: &Photo) -> Option<View> {
    let lens = nominal_intrinsics(photo.size_px.0, photo.size_px.1);
    // The nominal lens has no distortion, so its undistorted pixels are the photo's own.
    let shown = Shown {
        dots: &photo.screen.correspondences,
        homography: &photo.screen.homography,
        focal: lens.fx,
        center: Vector2::new(lens.cx, lens.cy),
        size_px: photo.size_px,
    };
    View::new(size_m, &shown)
}

fn long_side(photo: &Photo) -> f64 {
    f64::from(photo.size_px.0.max(photo.size_px.1))
}

mod tracks;

#[cfg(test)]
mod tests;
