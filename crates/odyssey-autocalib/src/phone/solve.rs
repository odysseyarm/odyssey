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

use std::collections::{BTreeMap, BTreeSet};

use nalgebra::{
    DMatrix, DVector, Dyn, Matrix2x3, Matrix3, OMatrix, Point2, Point3, Rotation3, U7,
    UnitQuaternion, Vector2, Vector3,
};
use normal::Normal;
use odyssey_common::{MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration, ScreenSurface};

use super::{Photo, nominal_intrinsics};
use crate::pattern::Picture;
use crate::placement::{Circle, PlacementError, tracker_order};
use crate::surface;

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
/// The most the dots may typically miss their fitted positions, as a share of the photo's longer
/// side. More means the screen isn't flat or a photo shows something else.
const MAX_DOT_SD: f64 = 0.0008;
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

/// Expected error of a dot's center in pixels. Raised to what the photos show if that is more.
const DOT_SD_PX: f64 = 0.25;
/// Beyond this many times its expected error, a dot's pull stops growing.
const DOT_PULL_LIMIT: f64 = 2.0;
/// Expected error of a light's center in pixels. Most of it is the light's housing, which looks
/// the same in every photo from one place.
const LIGHT_SD_PX: f64 = 0.5;

/// Expected range of the focal length around the nominal one, as a share of it.
const FOCAL_SD: f64 = 0.15;
/// Expected range of the two radial distortion terms.
const DISTORTION_SD: f64 = 0.1;
/// Expected change of the focal length between photos, from refocusing, as a share of it.
const REFOCUS_SD: f64 = 0.01;
/// Expected shift of the image center as shares of the longer side: what all photos have in
/// common, and what stabilization adds to each.
const CENTER_SD: f64 = 0.006;
const STABILIZED_SD: f64 = 0.012;
/// Expected distance of a marker from where its light appears on the glass, in meters: along
/// the glass and away from it.
const MARKER_SD_M: [f64; 3] = [0.1, 0.1, 0.03];
/// Expected range of each unknown that makes a projected picture crooked, see [`Crooked`].
const CROOKED_SD: f64 = 0.02;
/// Expected distance of a projected dot from its place in the crooked picture, in picture
/// heights: along the screen and away from it. A projector right below its screen throws the
/// light so flat that a wave moves a dot along the screen by several times the wave's height.
const DOT_SD_H: [f64; 3] = [0.06, 0.06, 0.02];
/// Expected error of a photo's first pose, in radians and in meters. Loose, so that only the
/// photos decide.
const POSE_SD: [f64; 2] = [1.0, 5.0];

/// Unknowns of the lens: focal length, two distortion terms and the image center.
const LENS: usize = 5;
/// Unknowns of a crooked picture.
const CROOKED: usize = 8;
/// Unknowns of one photo: focal length change, image center, rotation and translation.
const PER_PHOTO: usize = 9;

const MAX_STEPS: usize = 40;
/// The fit has settled when a step lowers the cost by less than this share.
const SETTLED: f64 = 1e-9;
/// Step for the numeric derivatives, as a share of each unknown's expected range.
const DERIVATIVE_STEP: f64 = 1e-5;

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
}

impl PhoneFit {
    /// The calibration to save. Photos don't show which way is down, so the screen counts as
    /// upright.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        calibration(self.size_m, &self.markers_m, self.surface.clone())
    }
}

/// The calibration of an upright screen with a picture `size_m` meters wide and high, and
/// `markers_m` in the order of [`PhoneFit::markers_m`]. The picture is flat without a `surface`.
pub fn calibration(
    size_m: [f64; 2],
    markers_m: &[Point3<f64>; MARKER_PATTERN_LEN],
    surface: Option<ScreenSurface>,
) -> ScreenCalibration<f32> {
    let [width, height] = size_m;
    let rectangle = Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0));
    let homography = surface.as_ref().and_then(surface::planar_fit);
    ScreenCalibration {
        marker_power: MarkerPower::default(),
        rotation: UnitQuaternion::identity(),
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
    fit: Fit,
    cameras: DVector<f64>,
    points: Vec<tracks::MeetingPoint>,
    /// The six that [`tracks::six_alike`] finds among `points`.
    six: Result<[usize; MARKER_PATTERN_LEN], PhoneError>,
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
                Some(View {
                    from_here: from(place),
                    ..View::new(size_m, photo)?
                })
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
            dots: dots_in(size_m, &all),
            views,
            free_dots: picture == Picture::Projected,
            size_m,
            markers: Vec::new(),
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
        let hidden_in = |six| tracks::hidden_in(photos, &fit, &cameras, size_m[1], &points, six);
        let six = match tracks::six_alike(photos, &points) {
            Ok(six) => {
                hidden_in(Some(&six)).map_or(Ok(six), |photo| Err(PhoneError::Hidden { photo }))
            }
            Err(PhoneError::Markers { found }) => Err(hidden_in(None)
                .map_or(PhoneError::Markers { found }, |photo| PhoneError::Hidden {
                    photo,
                })),
            Err(error) => Err(error),
        };
        let one_color = tracks::one_color(photos, &points);
        Ok(Self {
            size_m,
            picture,
            photos: photos.len(),
            one_color,
            fit,
            cameras,
            points,
            six,
            spread_deg,
        })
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
        })
    }
}

/// How far to the side of the screen's middle `photo` was taken from, in degrees.
///
/// 0 is straight in front and positive is to the right. This is good to a few degrees, because
/// one photo can't measure the lens. `None` if the photo's screen makes no sense.
pub fn viewing_angle(size_m: [f64; 2], photo: &Photo) -> Option<f64> {
    let camera = View::new(size_m, photo)?.pose.camera();
    // The viewer's side of the screen is toward negative z.
    let angle = (camera.x - size_m[0] / 2.0).atan2(-camera.z);
    angle.is_finite().then(|| angle.to_degrees())
}

fn long_side(photo: &Photo) -> f64 {
    f64::from(photo.size_px.0.max(photo.size_px.1))
}

/// A camera's place: takes a point on the screen's plane to the camera's frame, x to the right,
/// y down and z forward.
#[derive(Debug, Clone, Copy)]
struct Pose {
    rotation: Rotation3<f64>,
    translation: Vector3<f64>,
}

impl Pose {
    /// The camera's position in the screen's frame.
    fn camera(&self) -> Point3<f64> {
        Point3::from(-(self.rotation.inverse() * self.translation))
    }
}

/// What the fit uses of one photo.
#[derive(Debug, Clone)]
struct View {
    /// The dots it shows, by their index in [`Pattern::dots`](crate::pattern::Pattern::dots),
    /// with their pixels.
    dots: Vec<(usize, Point2<f64>)>,
    /// Nominal focal length in pixels.
    focal: f64,
    center: Vector2<f64>,
    long_side: f64,
    is_wide: bool,
    /// A first pose, from the dots and the nominal lens.
    pose: Pose,
    /// How many photos were taken from this place.
    from_here: usize,
}

impl View {
    fn new(size_m: [f64; 2], photo: &Photo) -> Option<Self> {
        let [width, height] = size_m;
        let lens = nominal_intrinsics(photo.size_px.0, photo.size_px.1);
        // The nominal lens has no distortion, so its undistorted pixels are the photo's own.
        let dots = photo
            .screen
            .correspondences
            .iter()
            .map(|c| (c.index, c.pixel))
            .collect();
        let to_camera = Matrix3::new(lens.fx, 0.0, lens.cx, 0.0, lens.fy, lens.cy, 0.0, 0.0, 1.0)
            .try_inverse()?
            * photo.screen.homography
            * Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0));
        Some(Self {
            dots,
            focal: lens.fx,
            center: Vector2::new(lens.cx, lens.cy),
            long_side: long_side(photo),
            is_wide: photo.size_px.0 > photo.size_px.1,
            pose: pose_of_plane(&to_camera)?,
            from_here: 1,
        })
    }
}

/// The dots that photos from numbered places show, by their index in the pattern.
fn dots_in(size_m: [f64; 2], photos: &[(usize, &Photo)]) -> BTreeMap<usize, Dot> {
    let mut dots = BTreeMap::new();
    for (place, photo) in photos {
        for seen in &photo.screen.correspondences {
            let next = dots.len();
            let dot = dots.entry(seen.index).or_insert_with(|| Dot {
                number: next,
                uv: seen.pattern,
                flat: Point3::new(seen.pattern.x * size_m[0], seen.pattern.y * size_m[1], 0.0),
                places: BTreeSet::new(),
            });
            dot.places.insert(*place);
        }
    }
    dots
}

/// The pose whose first two rotation columns and translation are `h`, up to scale.
fn pose_of_plane(h: &Matrix3<f64>) -> Option<Pose> {
    let scale = 2.0 / (h.column(0).norm() + h.column(1).norm());
    // The screen is in front of the camera.
    let h = h * scale * if h[(2, 2)] < 0.0 { -1.0 } else { 1.0 };
    if !h.iter().all(|v| v.is_finite()) {
        return None;
    }
    let (across, down) = (h.column(0).into_owned(), h.column(1).into_owned());
    let columns = Matrix3::from_columns(&[across, down, across.cross(&down)]);
    Some(Pose {
        rotation: Rotation3::from_matrix_eps(&columns, 1e-12, 100, Rotation3::identity()),
        translation: h.column(2).into_owned(),
    })
}

/// Takes small errors of `points`, three numbers each, to what is left of them once the points are
/// moved, turned and scaled to fit as well as they can. `None` if the points don't fix that.
fn shape_only(points: &[Point3<f64>]) -> Option<DMatrix<f64>> {
    let count = points.len() as f64;
    let middle = points.iter().map(|p| p.coords).sum::<Vector3<f64>>() / count;
    let mut moves = OMatrix::<f64, Dyn, U7>::zeros(3 * points.len());
    for (i, point) in points.iter().enumerate() {
        let arm = point.coords - middle;
        let mut own = moves.fixed_rows_mut::<3>(3 * i);
        own.fixed_columns_mut::<3>(0).fill_with_identity();
        own.fixed_columns_mut::<3>(3).copy_from(&arm.cross_matrix());
        own.set_column(6, &arm);
    }
    let along = moves.tr_mul(&moves).try_inverse()?;
    let all = DMatrix::identity(3 * points.len(), 3 * points.len());
    Some(all - &moves * along * moves.transpose())
}

/// The widest angle between two cameras, seen from the middle of the screen, in degrees.
fn spread_deg(size_m: [f64; 2], views: &[View]) -> f64 {
    let middle = Point3::new(size_m[0] / 2.0, size_m[1] / 2.0, 0.0);
    let toward: Vec<Vector3<f64>> = views.iter().map(|v| v.pose.camera() - middle).collect();
    let mut widest: f64 = 0.0;
    for (i, a) in toward.iter().enumerate() {
        for b in &toward[..i] {
            widest = widest.max(a.angle(b));
        }
    }
    widest.to_degrees()
}

/// A dot in the fit.
#[derive(Debug, Clone, PartialEq)]
struct Dot {
    /// Counts the dots in the order the photos showed them.
    number: usize,
    /// Its place in the picture.
    uv: Point2<f64>,
    /// Where it is if the picture is a flat rectangle, in meters.
    flat: Point3<f64>,
    /// The places it was seen from.
    places: BTreeSet<usize>,
}

/// A marker in the fit.
#[derive(Debug, Clone, PartialEq)]
struct Marker {
    /// Where its rays first met, in meters.
    start: Point3<f64>,
    /// Its light's pixel in each photo, where the photo shows it.
    pixels: Vec<Option<Point2<f64>>>,
}

/// One camera as the unknowns have it.
struct Camera {
    /// Focal length in pixels.
    focal: f64,
    distortion: [f64; 2],
    center: Vector2<f64>,
    pose: Pose,
}

impl Camera {
    fn project(&self, point: &Point3<f64>) -> Point2<f64> {
        let p = self.pose.rotation * point.coords + self.pose.translation;
        let n = p.xy() / p.z;
        Point2::from(self.focal * self.bend(n.norm_squared()) * n + self.center)
    }

    fn bend(&self, r2: f64) -> f64 {
        1.0 + self.distortion[0] * r2 + self.distortion[1] * r2 * r2
    }

    /// Where the ray toward `pixel` starts and its direction, in the screen's frame.
    fn ray(&self, pixel: Point2<f64>) -> (Point3<f64>, Vector3<f64>) {
        let bent = (pixel.coords - self.center) / self.focal;
        let mut n = bent;
        for _ in 0..10 {
            n = bent / self.bend(n.norm_squared());
        }
        let direction = self.pose.rotation.inverse() * n.push(1.0).normalize();
        (self.pose.camera(), direction)
    }
}

/// Something that a photo shows, and where it is as the unknowns have it.
struct Sight {
    pixel: Point2<f64>,
    place: Point3<f64>,
    /// Its number among the points that are unknown, if it is one.
    point: Option<usize>,
}

/// Where a crooked picture has its dots: a projective map of the flat rectangle that leaves the
/// middle about where it is.
struct Crooked {
    middle: Vector2<f64>,
    height: f64,
    /// A shift, how far each axis turns and stretches, and how much smaller the picture gets
    /// across and down. All in picture heights.
    by: [f64; CROOKED],
}

impl Crooked {
    fn place(&self, flat: &Point3<f64>) -> Point3<f64> {
        let p = (flat.xy().coords - self.middle) / self.height;
        let [right, down, xx, xy, yx, yy, across, along] = self.by;
        let moved = Vector2::new(
            right + (1.0 + xx) * p.x + xy * p.y,
            down + yx * p.x + (1.0 + yy) * p.y,
        ) / (1.0 + across * p.x + along * p.y);
        Point3::from((self.middle + moved * self.height).push(flat.z))
    }
}

/// The least-squares problem. Each unknown is stored as its distance from a starting value: the
/// lens, then each photo's, then the crooked picture's, then each point's. A flat picture has
/// none of the latter, and its only points are the markers. Otherwise the dots are points too.
#[derive(Debug, Clone)]
struct Fit {
    views: Vec<View>,
    dots: BTreeMap<usize, Dot>,
    /// Width and height of the picture in meters.
    size_m: [f64; 2],
    /// Whether the picture can be crooked and uneven, instead of a flat rectangle.
    free_dots: bool,
    markers: Vec<Marker>,
    /// Expected error of a dot in pixels.
    dot_sd: f64,
}

impl Fit {
    /// How many unknowns come before the points'.
    fn shared(&self) -> usize {
        self.first_crooked() + if self.free_dots { CROOKED } else { 0 }
    }

    fn first_crooked(&self) -> usize {
        LENS + PER_PHOTO * self.views.len()
    }

    fn crooked(&self, unknowns: &DVector<f64>) -> Crooked {
        let [width, height] = self.size_m;
        Crooked {
            middle: Vector2::new(width, height) / 2.0,
            height,
            by: if self.free_dots {
                std::array::from_fn(|i| unknowns[self.first_crooked() + i])
            } else {
                [0.0; CROOKED]
            },
        }
    }

    /// The number of the first marker among the points.
    fn first_marker(&self) -> usize {
        if self.free_dots { self.dots.len() } else { 0 }
    }

    fn points(&self) -> usize {
        self.first_marker() + self.markers.len()
    }

    fn unknowns(&self) -> usize {
        self.shared() + 3 * self.points()
    }

    /// How far a point is from its starting place.
    fn moved(&self, point: usize, unknowns: &DVector<f64>) -> Vector3<f64> {
        unknowns
            .fixed_rows::<3>(self.shared() + 3 * point)
            .into_owned()
    }

    fn marker_places(&self, unknowns: &DVector<f64>) -> Vec<Point3<f64>> {
        let first = self.first_marker();
        let markers = self.markers.iter().enumerate();
        markers
            .map(|(i, marker)| marker.start + self.moved(first + i, unknowns))
            .collect()
    }

    /// Where the dots are that were seen from enough places, with where the picture has them.
    fn measured_dots(&self, unknowns: &DVector<f64>) -> Vec<(Point2<f64>, Point3<f64>)> {
        /// Rays from one place alone don't meet.
        const NEEDED: usize = 2;
        let crooked = self.crooked(unknowns);
        self.dots
            .values()
            .filter(|dot| dot.places.len() >= NEEDED)
            .map(|dot| (dot.uv, self.place_of(dot, &crooked, unknowns)))
            .collect()
    }

    /// Where `dot` is, in a picture as `crooked` as `unknowns` have it.
    fn place_of(&self, dot: &Dot, crooked: &Crooked, unknowns: &DVector<f64>) -> Point3<f64> {
        if self.free_dots {
            crooked.place(&dot.flat) + self.moved(dot.number, unknowns)
        } else {
            dot.flat
        }
    }

    fn camera(&self, index: usize, unknowns: &DVector<f64>) -> Camera {
        let view = &self.views[index];
        let own = unknowns.fixed_rows::<PER_PHOTO>(LENS + PER_PHOTO * index);
        Camera {
            focal: view.focal * (1.0 + unknowns[0] + own[0]),
            distortion: [unknowns[1], unknowns[2]],
            center: view.center + own.fixed_rows::<2>(1) + self.shared_shift(view, unknowns),
            pose: Pose {
                rotation: Rotation3::new(own.fixed_rows::<3>(3).into_owned()) * view.pose.rotation,
                translation: view.pose.translation + own.fixed_rows::<3>(6),
            },
        }
    }

    /// How far the image center is off in all photos. In one that was taken with the phone turned
    /// the other way, it is off in another direction, so there it only counts as that photo's own.
    fn shared_shift(&self, view: &View, unknowns: &DVector<f64>) -> Vector2<f64> {
        if view.is_wide == self.views[0].is_wide {
            unknowns.fixed_rows::<2>(3).into_owned()
        } else {
            Vector2::zeros()
        }
    }

    /// The expected range of every unknown.
    fn ranges(&self) -> DVector<f64> {
        let mut ranges = vec![FOCAL_SD, DISTORTION_SD, DISTORTION_SD];
        ranges.extend([CENTER_SD * self.views[0].long_side; 2]);
        for view in &self.views {
            let own = if view.is_wide == self.views[0].is_wide {
                STABILIZED_SD
            } else {
                CENTER_SD.hypot(STABILIZED_SD)
            };
            let center = own * view.long_side;
            ranges.extend([REFOCUS_SD, center, center]);
            ranges.extend([POSE_SD[0]; 3]);
            ranges.extend([POSE_SD[1]; 3]);
        }
        if self.free_dots {
            ranges.extend([CROOKED_SD; CROOKED]);
        }
        for _ in 0..self.first_marker() {
            ranges.extend(DOT_SD_H.map(|sd| sd * self.size_m[1]));
        }
        for _ in &self.markers {
            ranges.extend(MARKER_SD_M);
        }
        DVector::from_vec(ranges)
    }

    fn dots_in(&self, index: usize, unknowns: &DVector<f64>) -> impl Iterator<Item = Sight> {
        let crooked = self.crooked(unknowns);
        self.views[index].dots.iter().map(move |(dot, pixel)| {
            let dot = &self.dots[dot];
            Sight {
                pixel: *pixel,
                place: self.place_of(dot, &crooked, unknowns),
                point: self.free_dots.then_some(dot.number),
            }
        })
    }

    fn lights_in(&self, index: usize, unknowns: &DVector<f64>) -> impl Iterator<Item = Sight> {
        let markers = self.markers.iter().enumerate();
        markers.filter_map(move |(i, marker)| {
            let point = self.first_marker() + i;
            Some(Sight {
                pixel: marker.pixels[index]?,
                place: marker.start + self.moved(point, unknowns),
                point: Some(point),
            })
        })
    }

    /// How far each dot of a photo is from where the photo shows it, in pixels.
    fn dot_misses(&self, index: usize, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        let camera = self.camera(index, unknowns);
        self.dots_in(index, unknowns)
            .map(|dot| dot.pixel - camera.project(&dot.place))
            .collect()
    }

    /// The same for the markers the photo shows.
    fn light_misses(&self, index: usize, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        let camera = self.camera(index, unknowns);
        self.lights_in(index, unknowns)
            .map(|light| light.pixel - camera.project(&light.place))
            .collect()
    }

    /// Expected error of a light's center in one photo, in pixels. All photos from one place
    /// together say as much about the light as one of them.
    fn light_sd(&self, index: usize) -> f64 {
        LIGHT_SD_PX * (self.views[index].from_here as f64).sqrt()
    }

    fn misses(&self, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        (0..self.views.len())
            .flat_map(|i| {
                let mut misses = self.dot_misses(i, unknowns);
                misses.extend(self.light_misses(i, unknowns));
                misses
            })
            .collect()
    }

    /// The typical error of a dot in pixels, unmoved by a few bad ones.
    fn typical_dot_miss(&self, unknowns: &DVector<f64>) -> f64 {
        let mut sizes: Vec<f64> = (0..self.views.len())
            .flat_map(|i| self.dot_misses(i, unknowns))
            .flat_map(|miss| [miss.x.abs(), miss.y.abs()])
            .collect();
        // Free dots move toward what the photos show, which hides a part of the error.
        let shown = sizes.len() as f64;
        let hidden = if self.free_dots {
            3.0 * self.dots.len() as f64
        } else {
            0.0
        };
        let share = ((shown - hidden) / shown).max(0.1).sqrt();
        // 1.48 turns the median distance into a standard deviation.
        super::median(&mut sizes).map_or(f64::INFINITY, |middle| 1.48 * middle / share)
    }

    /// The misses of one photo in units of their expected error, two for each dot and then two
    /// for each light.
    fn residuals(&self, index: usize, unknowns: &DVector<f64>) -> DVector<f64> {
        let dots = self.dot_misses(index, unknowns).into_iter();
        let lights = self.light_misses(index, unknowns).into_iter();
        let scaled: Vec<f64> = dots
            .map(|miss| miss / self.dot_sd)
            .chain(lights.map(|miss| miss / self.light_sd(index)))
            .flat_map(|miss| [miss.x, miss.y])
            .collect();
        DVector::from_vec(scaled)
    }

    /// How far the dot or light number `i` of `residuals` is off, if it is a dot far off, which
    /// counts for less.
    fn far_off(&self, index: usize, residuals: &DVector<f64>, i: usize) -> Option<f64> {
        let size = residuals.fixed_rows::<2>(2 * i).norm();
        (i < self.views[index].dots.len() && size > DOT_PULL_LIMIT).then_some(size)
    }

    /// Huber's loss for the dots, and the sum of squares for the rest.
    fn cost(&self, unknowns: &DVector<f64>, ranges: &DVector<f64>) -> f64 {
        let photos: f64 = (0..self.views.len())
            .map(|index| {
                let residuals = self.residuals(index, unknowns);
                (0..residuals.len() / 2)
                    .map(|i| match self.far_off(index, &residuals, i) {
                        Some(size) => (2.0 * size - DOT_PULL_LIMIT) * DOT_PULL_LIMIT,
                        None => residuals.fixed_rows::<2>(2 * i).norm_squared(),
                    })
                    .sum::<f64>()
            })
            .sum();
        photos + unknowns.component_div(ranges).norm_squared()
    }

    /// Expected error of the least certain marker's position in meters, one standard deviation.
    fn marker_error(&self, unknowns: &DVector<f64>) -> f64 {
        let normal = self.linearize(unknowns, &self.ranges());
        let Some(mut covariance) = normal.covariance(self.first_marker()) else {
            return f64::INFINITY;
        };
        if self.free_dots {
            let Some(shape) = shape_only(&self.marker_places(unknowns)) else {
                return f64::INFINITY;
            };
            covariance = &shape * covariance * &shape;
        }
        let largest = (0..self.markers.len())
            .map(|i| covariance.fixed_view::<3, 3>(3 * i, 3 * i).trace())
            .fold(0.0, f64::max);
        // If the lights fit worse than expected, so does the expected error.
        let (mut squares, mut shown) = (0.0, 0.0);
        for (index, view) in self.views.iter().enumerate() {
            for miss in self.light_misses(index, unknowns) {
                squares += (miss / self.light_sd(index)).norm_squared();
                shown += 2.0 / view.from_here as f64;
            }
        }
        let worse = squares / (shown - 3.0 * self.markers.len() as f64).max(1.0);
        (largest * worse.max(1.0)).sqrt()
    }

    /// The normal equations at `unknowns`.
    fn linearize(&self, unknowns: &DVector<f64>, ranges: &DVector<f64>) -> Normal {
        let weights = ranges.map(|r| (r * r).recip());
        let mut normal = Normal::new(&weights, unknowns, self.shared());
        for index in 0..self.views.len() {
            let own = LENS + PER_PHOTO * index;
            let columns: Vec<usize> = (0..LENS)
                .chain(own..own + PER_PHOTO)
                .chain(self.first_crooked()..self.shared())
                .collect();
            let here = self.residuals(index, unknowns);
            // With these weights, the squares pull as hard as the loss does.
            let weights = DVector::from_fn(here.len(), |row, _| {
                let far_off = self.far_off(index, &here, row / 2);
                far_off.map_or(1.0, |size| (DOT_PULL_LIMIT / size).sqrt())
            });
            let far = here.clone();
            let slope_of = |moved: &DVector<f64>| {
                (self.residuals(index, moved) - &far).component_mul(&weights)
            };
            let mut slopes = DMatrix::zeros(here.len(), columns.len());
            for (column, &unknown) in columns.iter().enumerate() {
                let step = DERIVATIVE_STEP * ranges[unknown];
                let mut moved = unknowns.clone();
                moved[unknown] += step;
                slopes.set_column(column, &(slope_of(&moved) / step));
            }
            let here = here.component_mul(&weights);
            let square = slopes.tr_mul(&slopes);
            let pull = slopes.tr_mul(&here);
            for (a, &row) in columns.iter().enumerate() {
                normal.downhill[row] -= pull[a];
                for (b, &column) in columns.iter().enumerate() {
                    normal.cameras[(row, column)] += square[(a, b)];
                }
            }

            let sights: Vec<Sight> = self
                .dots_in(index, unknowns)
                .chain(self.lights_in(index, unknowns))
                .collect();
            // Each pixel depends on one point, so all of them can move at once.
            let toward: [DVector<f64>; 3] = std::array::from_fn(|axis| {
                let mut moved = unknowns.clone();
                for unknown in (self.shared() + axis..unknowns.len()).step_by(3) {
                    moved[unknown] += DERIVATIVE_STEP * ranges[unknown];
                }
                slope_of(&moved)
            });
            for (i, sight) in sights.iter().enumerate() {
                let Some(point) = sight.point else { continue };
                let first = self.shared() + 3 * point;
                let slope = Matrix2x3::from_fn(|row, axis| {
                    toward[axis][2 * i + row] / (DERIVATIVE_STEP * ranges[first + axis])
                });
                let part = &mut normal.points[point];
                part.own += slope.transpose() * slope;
                part.downhill -= slope.transpose() * here.fixed_rows::<2>(2 * i);
                let with_cameras = slope.transpose() * slopes.fixed_rows::<2>(2 * i);
                for (a, &column) in columns.iter().enumerate() {
                    let mut across = part.with_cameras.column_mut(column);
                    across += with_cameras.column(a);
                }
            }
        }
        normal
    }

    /// Levenberg-Marquardt from the starting values.
    fn run(&self) -> DVector<f64> {
        self.run_from(DVector::zeros(self.unknowns()))
    }

    fn run_from(&self, mut unknowns: DVector<f64>) -> DVector<f64> {
        let ranges = self.ranges();
        let mut cost = self.cost(&unknowns, &ranges);
        let mut damping = 1e-3;
        for _ in 0..MAX_STEPS {
            let normal = self.linearize(&unknowns, &ranges);
            let mut before = cost;
            // Raise the damping until a step helps.
            while damping < 1e9 {
                let next = normal.step(damping).map(|step| &unknowns + step);
                if let Some(next) = next {
                    let next_cost = self.cost(&next, &ranges);
                    if next_cost < cost {
                        before = cost;
                        (unknowns, cost) = (next, next_cost);
                        damping = (damping * 0.1).max(1e-12);
                        break;
                    }
                }
                damping *= 10.0;
            }
            if before - cost <= SETTLED * cost {
                break;
            }
        }
        unknowns
    }
}

mod normal;
mod tracks;

#[cfg(test)]
mod tests;
