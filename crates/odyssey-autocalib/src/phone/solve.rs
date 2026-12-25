//! Fits the phone's lens, where each photo was taken from, and the markers' positions to
//! everything the photos show at once.
//!
//! The screen is flat and its size is known, so its dots are the ruler:
//!
//! 1. The dots alone fix the lens and the camera positions. A few badly placed dots have little
//!    say, because their pull stops growing with their distance.
//! 2. Lights in different photos are the same light if the rays toward them meet in one point.
//!    That drops reflections, which move with the phone, and lamps behind the screen.
//! 3. Six of those points are the markers. They all look the same, which tells them from a
//!    standby light.
//! 4. Dots and markers are fitted together, which also gives the markers' expected error.
//!
//! Every step that finds too little or too much evidence is an error, so a doubtful
//! calibration is never returned.

use std::collections::BTreeSet;

use nalgebra::{
    DMatrix, DVector, Matrix3, Point2, Point3, Rotation3, UnitQuaternion, Vector2, Vector3,
};
use odyssey_common::{MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration};

use super::{Photo, nominal_intrinsics};
use crate::placement::{Circle, PlacementError, tracker_order};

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
/// The largest expected error of a marker's position that is still a calibration, in meters.
pub const MAX_ERROR_M: f64 = 0.004;

/// Expected error of a dot's center in pixels. Raised to what the photos show if that is more.
const DOT_SD_PX: f64 = 0.25;
/// Beyond this many times its expected error, a dot's pull stops growing.
const DOT_PULL_LIMIT: f64 = 2.0;
/// Expected error of a light's center in pixels.
const LIGHT_SD_PX: f64 = 0.5;

/// Expected range of the focal length around the nominal one, as a share of it.
const FOCAL_SD: f64 = 0.15;
/// Expected range of the two radial distortion terms.
const DISTORTION_SD: f64 = 0.1;
/// Expected change of the focal length between photos, from refocusing, as a share of it.
const REFOCUS_SD: f64 = 0.01;
/// Expected shift of the image center, from stabilization, as a share of the longer side.
const CENTER_SD: f64 = 0.01;
/// Expected distance of a marker from where its light appears on the glass, in meters: along
/// the glass and away from it.
const MARKER_SD_M: [f64; 3] = [0.1, 0.1, 0.03];
/// Expected error of a photo's first pose, in radians and in meters. Loose, so that only the
/// photos decide.
const POSE_SD: [f64; 2] = [1.0, 5.0];

/// Unknowns of the lens: focal length and two distortion terms.
const LENS: usize = 3;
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
    #[error("the photos don't fit one flat screen, its dots are {miss_px:.1} px off")]
    Inconsistent { miss_px: f64 },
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
    /// Expected error of the least certain marker's position in meters, one standard deviation.
    pub error_m: f64,
    /// Root-mean-square distance between what the photos show and the fit, in pixels.
    pub rms_px: f64,
    /// Angle between the two places that are farthest apart, seen from the screen, in degrees.
    pub spread_deg: f64,
}

impl PhoneFit {
    /// The calibration to save. Photos don't show which way is down, so the screen counts as
    /// upright, as it does in manual calibration.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        calibration(self.size_m, &self.markers_m)
    }
}

/// The calibration of a flat, upright screen with a picture `size_m` meters wide and high, and
/// `markers_m` in the order of [`PhoneFit::markers_m`].
pub fn calibration(
    size_m: [f64; 2],
    markers_m: &[Point3<f64>; MARKER_PATTERN_LEN],
) -> ScreenCalibration<f32> {
    let [width, height] = size_m;
    ScreenCalibration {
        marker_power: MarkerPower::default(),
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0))
            .cast(),
        object_points: markers_m.map(nalgebra::OPoint::cast),
        surface: None,
    }
}

/// Measures the markers of a screen `size_m` meters wide and high from `photos`, all taken
/// with the same camera from different places.
///
/// # Errors
///
/// Returns [`PhoneError`] when the size is unusable, when the photos were taken too close
/// together or don't fit one flat screen, when they don't show exactly six markers, or when
/// the result would not be accurate enough.
pub fn solve(size_m: [f64; 2], photos: &[Photo]) -> Result<PhoneFit, PhoneError> {
    let survey = Survey::new(size_m, photos)?;
    survey.measure(survey.markers()?)
}

/// What photos of one screen show together, before six of the lights are taken for the markers.
///
/// Usually [`solve`] is enough. When another light looks like a marker, a person can pick the
/// six from [`Survey::lights`] instead.
#[derive(Debug, Clone)]
pub struct Survey {
    size_m: [f64; 2],
    fit: Fit,
    cameras: DVector<f64>,
    points: Vec<tracks::MeetingPoint>,
    /// The six that [`tracks::six_alike`] finds among `points`.
    six: Result<[usize; MARKER_PATTERN_LEN], PhoneError>,
    spread_deg: f64,
}

impl Survey {
    /// Finds where the photos were taken from and which lights stay in place near the glass.
    ///
    /// # Errors
    ///
    /// Returns [`PhoneError`] when the size is unusable, or when the photos were taken too close
    /// together or don't fit one flat screen.
    pub fn new(size_m: [f64; 2], photos: &[Photo]) -> Result<Self, PhoneError> {
        if !size_m.iter().all(|s| s.is_finite() && *s > 0.0) {
            return Err(PhoneError::Size);
        }
        let unreadable = PhoneError::Inconsistent {
            miss_px: f64::INFINITY,
        };
        let views: Vec<View> = photos
            .iter()
            .map(|photo| View::new(size_m, photo))
            .collect::<Option<_>>()
            .ok_or(unreadable)?;
        let spread_deg = spread_deg(size_m, &views);
        if spread_deg < MIN_SPREAD_DEG {
            return Err(PhoneError::TooClose {
                degrees: spread_deg,
            });
        }

        let mut fit = Fit {
            views,
            markers: Vec::new(),
            dot_sd: DOT_SD_PX,
        };
        let cameras = fit.run();
        let miss_px = fit.typical_dot_miss(&cameras);
        let long_side = photos.iter().map(long_side).fold(f64::INFINITY, f64::min);
        // Comparisons with NaN are false, so a miss that is not a number fails too.
        let flat = miss_px <= MAX_DOT_SD * long_side;
        if !flat {
            return Err(PhoneError::Inconsistent { miss_px });
        }
        fit.dot_sd = miss_px.max(DOT_SD_PX);

        let points = tracks::meeting_points(photos, &fit, &cameras, size_m[1]);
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
        Ok(Self {
            size_m,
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
        let accurate = error_m <= MAX_ERROR_M;
        if !accurate {
            return Err(PhoneError::Uncertain { error_m });
        }
        let places = fit.marker_places(&unknowns);
        let places: [Point3<f64>; MARKER_PATTERN_LEN] = std::array::from_fn(|i| places[i]);
        let order = tracker_order(&places.map(|m| m.xy()))?;
        let misses = fit.misses(&unknowns);
        let squares: f64 = misses.iter().map(Vector2::norm_squared).sum();
        Ok(PhoneFit {
            size_m: self.size_m,
            markers_m: order.order.map(|i| places[i]),
            lights: (0..fit.views.len())
                .map(|photo| order.order.map(|i| fit.markers[i].lights[photo]))
                .collect(),
            seed_circle: order.seed_circle,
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
    /// Dots on the glass, in meters, with their pixels.
    dots: Vec<(Point3<f64>, Point2<f64>)>,
    /// Nominal focal length in pixels.
    focal: f64,
    center: Vector2<f64>,
    long_side: f64,
    /// A first pose, from the dots and the nominal lens.
    pose: Pose,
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
            .map(|c| {
                let on_glass = Point3::new(c.pattern.x * width, c.pattern.y * height, 0.0);
                (on_glass, c.pixel)
            })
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
            pose: pose_of_plane(&to_camera)?,
        })
    }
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

/// A marker in the fit.
#[derive(Debug, Clone, PartialEq)]
struct Marker {
    /// Where its rays first met, in meters.
    start: Point3<f64>,
    /// Its index among each photo's lights.
    lights: Vec<Option<usize>>,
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

/// The least-squares problem. Each unknown is stored as its distance from a starting value: the
/// lens, then each photo's, then each marker's.
#[derive(Debug, Clone)]
struct Fit {
    views: Vec<View>,
    markers: Vec<Marker>,
    /// Expected error of a dot in pixels.
    dot_sd: f64,
}

impl Fit {
    fn first_marker(&self) -> usize {
        LENS + PER_PHOTO * self.views.len()
    }

    fn unknowns(&self) -> usize {
        self.first_marker() + 3 * self.markers.len()
    }

    fn marker_places(&self, unknowns: &DVector<f64>) -> Vec<Point3<f64>> {
        let first = self.first_marker();
        let moved = |i: usize| unknowns.fixed_rows::<3>(first + 3 * i);
        (0..self.markers.len())
            .map(|i| self.markers[i].start + moved(i))
            .collect()
    }

    fn camera(&self, index: usize, unknowns: &DVector<f64>) -> Camera {
        let view = &self.views[index];
        let own = unknowns.fixed_rows::<PER_PHOTO>(LENS + PER_PHOTO * index);
        Camera {
            focal: view.focal * (1.0 + unknowns[0] + own[0]),
            distortion: [unknowns[1], unknowns[2]],
            center: view.center + own.fixed_rows::<2>(1),
            pose: Pose {
                rotation: Rotation3::new(own.fixed_rows::<3>(3).into_owned()) * view.pose.rotation,
                translation: view.pose.translation + own.fixed_rows::<3>(6),
            },
        }
    }

    /// The expected range of every unknown.
    fn ranges(&self) -> DVector<f64> {
        let mut ranges = vec![FOCAL_SD, DISTORTION_SD, DISTORTION_SD];
        for view in &self.views {
            let center = CENTER_SD * view.long_side;
            ranges.extend([REFOCUS_SD, center, center]);
            ranges.extend([POSE_SD[0]; 3]);
            ranges.extend([POSE_SD[1]; 3]);
        }
        for _ in &self.markers {
            ranges.extend(MARKER_SD_M);
        }
        DVector::from_vec(ranges)
    }

    /// How far each dot of a photo is from where the photo shows it, in pixels.
    fn dot_misses(&self, index: usize, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        let camera = self.camera(index, unknowns);
        let dots = self.views[index].dots.iter();
        dots.map(|(point, pixel)| pixel - camera.project(point))
            .collect()
    }

    /// The same for the markers the photo shows.
    fn light_misses(&self, index: usize, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        let camera = self.camera(index, unknowns);
        self.markers
            .iter()
            .zip(self.marker_places(unknowns))
            .filter_map(|(marker, place)| Some(marker.pixels[index]? - camera.project(&place)))
            .collect()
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
        // 1.48 turns the median distance into a standard deviation.
        super::median(&mut sizes).map_or(f64::INFINITY, |middle| 1.48 * middle)
    }

    /// The misses of one photo in units of their expected error. A dot far off counts for less,
    /// so that the sum of squares is Huber's loss.
    fn residuals(&self, index: usize, unknowns: &DVector<f64>) -> DVector<f64> {
        let dots = self.dot_misses(index, unknowns).into_iter().map(|miss| {
            let miss = miss / self.dot_sd;
            let size = miss.norm();
            if size <= DOT_PULL_LIMIT {
                miss
            } else {
                miss * ((2.0 * size - DOT_PULL_LIMIT) * DOT_PULL_LIMIT).sqrt() / size
            }
        });
        let lights = self.light_misses(index, unknowns);
        let scaled: Vec<f64> = dots
            .chain(lights.into_iter().map(|miss| miss / LIGHT_SD_PX))
            .flat_map(|miss| [miss.x, miss.y])
            .collect();
        DVector::from_vec(scaled)
    }

    fn cost(&self, unknowns: &DVector<f64>, ranges: &DVector<f64>) -> f64 {
        let photos: f64 = (0..self.views.len())
            .map(|i| self.residuals(i, unknowns).norm_squared())
            .sum();
        photos + unknowns.component_div(ranges).norm_squared()
    }

    /// Expected error of the least certain marker's position in meters, one standard deviation.
    fn marker_error(&self, unknowns: &DVector<f64>) -> f64 {
        let (normal, _) = self.linearize(unknowns, &self.ranges());
        let Some(factor) = normal.cholesky() else {
            return f64::INFINITY;
        };
        let covariance = factor.inverse();
        let first = self.first_marker();
        let largest = (0..self.markers.len())
            .map(|i| {
                covariance
                    .fixed_view::<3, 3>(first + 3 * i, first + 3 * i)
                    .trace()
            })
            .fold(0.0, f64::max);
        // If the lights fit worse than expected, so does the expected error.
        let misses: Vec<Vector2<f64>> = (0..self.views.len())
            .flat_map(|i| self.light_misses(i, unknowns))
            .collect();
        let squares: f64 = misses.iter().map(Vector2::norm_squared).sum();
        let spare = (2.0 * misses.len() as f64 - 3.0 * self.markers.len() as f64).max(1.0);
        let worse = squares / (LIGHT_SD_PX * LIGHT_SD_PX) / spare;
        (largest * worse.max(1.0)).sqrt()
    }

    /// The normal equations at `unknowns`.
    fn linearize(
        &self,
        unknowns: &DVector<f64>,
        ranges: &DVector<f64>,
    ) -> (DMatrix<f64>, DVector<f64>) {
        let weights = ranges.map(|r| (r * r).recip());
        let mut normal = DMatrix::from_diagonal(&weights);
        let mut downhill = -unknowns.component_mul(&weights);
        for index in 0..self.views.len() {
            let own = LENS + PER_PHOTO * index;
            let columns: Vec<usize> = (0..LENS)
                .chain(own..own + PER_PHOTO)
                .chain(self.first_marker()..self.unknowns())
                .collect();
            let here = self.residuals(index, unknowns);
            let mut slopes = DMatrix::zeros(here.len(), columns.len());
            for (column, &unknown) in columns.iter().enumerate() {
                let step = DERIVATIVE_STEP * ranges[unknown];
                let mut moved = unknowns.clone();
                moved[unknown] += step;
                slopes.set_column(column, &((self.residuals(index, &moved) - &here) / step));
            }
            let square = slopes.tr_mul(&slopes);
            let pull = slopes.tr_mul(&here);
            for (a, &row) in columns.iter().enumerate() {
                downhill[row] -= pull[a];
                for (b, &column) in columns.iter().enumerate() {
                    normal[(row, column)] += square[(a, b)];
                }
            }
        }
        (normal, downhill)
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
            let (normal, downhill) = self.linearize(&unknowns, &ranges);
            let mut before = cost;
            // Raise the damping until a step helps.
            while damping < 1e9 {
                let mut damped = normal.clone();
                for i in 0..damped.nrows() {
                    damped[(i, i)] *= 1.0 + damping;
                }
                let next = damped
                    .cholesky()
                    .map(|factor| &unknowns + factor.solve(&downhill));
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

mod tracks;

#[cfg(test)]
mod tests;
