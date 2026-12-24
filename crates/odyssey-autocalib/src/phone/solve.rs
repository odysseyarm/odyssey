//! Fits the phone's lens, where each photo was taken from, and the markers' positions to
//! everything the photos show at once.
//!
//! The screen is flat and its size is known, so its dots are the ruler. They fix the lens and
//! the camera positions, and each marker is then where the rays from the photos meet. That
//! includes how far it sits in front of or behind the glass.

use nalgebra::{
    DMatrix, DVector, Matrix3, Point2, Point3, Rotation3, UnitQuaternion, Vector2, Vector3,
};
use odyssey_common::{MARKER_PATTERN_LEN, MarkerPower, ScreenCalibration};

use super::{Photo, nominal_intrinsics};
use crate::placement::{Circle, PlacementError, tracker_order};

/// How far apart a marker's light may appear on the screen's plane in two photos, in screen
/// heights. A marker in front of the glass shifts a little between places.
const MATCH_H: f64 = 0.06;
/// The least angle between the two places that are farthest apart, seen from the screen, in
/// degrees. Rays that meet at a smaller angle don't fix a marker's depth.
const MIN_SPREAD_DEG: f64 = 20.0;
/// The most a point may miss its fitted position, as a share of the photo's longer side.
const MAX_MISS: f64 = 0.002;

/// Expected error of a dot's center in pixels.
const DOT_SD_PX: f64 = 0.25;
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

/// Unknowns shared by all photos: focal length, two distortion terms, and the markers.
const SHARED: usize = 3 + 3 * MARKER_PATTERN_LEN;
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
    #[error("{found} markers are in the same place in every photo, need exactly 6")]
    Markers { found: usize },
    #[error("the photos are only {degrees:.0} degrees apart")]
    TooClose { degrees: f64 },
    #[error("the photos don't fit together, a point is {miss_px:.1} px off")]
    Inconsistent { miss_px: f64 },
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
    /// See [`crate::session::Review::seed_circle`].
    pub seed_circle: Option<Circle>,
    /// Root-mean-square distance between what the photos show and the fit, in pixels.
    pub rms_px: f64,
    /// Angle between the two places that are farthest apart, seen from the screen, in degrees.
    pub spread_deg: f64,
}

impl PhoneFit {
    /// The calibration to save. Photos don't show which way is down, so the screen counts as
    /// upright, as it does in manual calibration.
    pub fn calibration(&self) -> ScreenCalibration<f32> {
        let [width, height] = self.size_m;
        ScreenCalibration {
            marker_power: MarkerPower::default(),
            rotation: UnitQuaternion::identity(),
            homography: Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0))
                .cast(),
            object_points: self.markers_m.map(nalgebra::OPoint::cast),
            surface: None,
        }
    }
}

/// Measures the markers of a screen `size_m` meters wide and high from `photos`, all taken
/// with the same camera from different places.
///
/// # Errors
///
/// Returns [`PhoneError`] when the size is unusable, when the photos don't agree on six
/// markers, or when they were taken too close together or don't fit one flat screen.
pub fn solve(size_m: [f64; 2], photos: &[Photo]) -> Result<PhoneFit, PhoneError> {
    if !size_m.iter().all(|s| s.is_finite() && *s > 0.0) {
        return Err(PhoneError::Size);
    }
    let lights = common_lights(photos)?;
    let views: Vec<View> = photos
        .iter()
        .zip(&lights)
        .map(|(photo, lights)| View::new(size_m, photo, lights))
        .collect::<Option<_>>()
        .ok_or(PhoneError::Inconsistent {
            miss_px: f64::INFINITY,
        })?;
    let spread_deg = spread_deg(size_m, &views);
    if spread_deg < MIN_SPREAD_DEG {
        return Err(PhoneError::TooClose {
            degrees: spread_deg,
        });
    }

    let fit = Fit {
        on_glass: on_glass(size_m, &lights, photos),
        views,
    };
    let unknowns = fit.run();
    let misses = fit.misses(&unknowns);
    let long_side = photos.iter().map(long_side).fold(f64::INFINITY, f64::min);
    // A miss that is not a number fails too.
    if !misses.iter().all(|m| m.norm() <= MAX_MISS * long_side) {
        let miss_px = misses.iter().map(Vector2::norm).fold(0.0, f64::max);
        return Err(PhoneError::Inconsistent { miss_px });
    }

    let markers = fit.markers(&unknowns);
    let order = tracker_order(&markers.map(|m| m.xy()))?;
    let squares: f64 = misses.iter().map(Vector2::norm_squared).sum();
    Ok(PhoneFit {
        size_m,
        markers_m: order.order.map(|i| markers[i]),
        seed_circle: order.seed_circle,
        rms_px: (squares / misses.len() as f64).sqrt(),
        spread_deg,
    })
}

fn long_side(photo: &Photo) -> f64 {
    f64::from(photo.size_px.0.max(photo.size_px.1))
}

/// The six lights that appear in the same place on the screen's plane in every photo. Entry
/// `[photo][marker]` indexes the photo's lights. A reflection moves when the phone does, and
/// something behind the screen shifts, so neither is in the same place twice.
fn common_lights(photos: &[Photo]) -> Result<Vec<[usize; MARKER_PATTERN_LEN]>, PhoneError> {
    let Some((first, others)) = photos.split_first() else {
        return Err(PhoneError::Markers { found: 0 });
    };
    let nearest = |photo: &Photo, to: Point2<f64>| {
        let distance = |i: usize| (photo.lights[i].on_screen - to).norm();
        (0..photo.lights.len())
            .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
            .filter(|&i| distance(i) <= MATCH_H)
    };
    let found: Vec<Vec<usize>> = (0..first.lights.len())
        .filter_map(|i| {
            let mut places = vec![i];
            for photo in others {
                let j = nearest(photo, first.lights[i].on_screen)?;
                // Two lights must not share one in another photo.
                if nearest(first, photo.lights[j].on_screen)? != i {
                    return None;
                }
                places.push(j);
            }
            Some(places)
        })
        .collect();
    let six: &[Vec<usize>; MARKER_PATTERN_LEN] = found
        .as_slice()
        .try_into()
        .map_err(|_wrong_count| PhoneError::Markers { found: found.len() })?;
    Ok((0..photos.len())
        .map(|photo| std::array::from_fn(|marker| six[marker][photo]))
        .collect())
}

/// Where each marker's light appears on the glass, averaged over the photos, in meters.
fn on_glass(
    size_m: [f64; 2],
    lights: &[[usize; MARKER_PATTERN_LEN]],
    photos: &[Photo],
) -> [Point3<f64>; MARKER_PATTERN_LEN] {
    std::array::from_fn(|marker| {
        let sum: Vector2<f64> = photos
            .iter()
            .zip(lights)
            .map(|(photo, lights)| photo.lights[lights[marker]].on_screen.coords)
            .sum();
        Point3::from((sum * size_m[1] / photos.len() as f64).push(0.0))
    })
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
    /// Pixels of the marker lights.
    lights: [Point2<f64>; MARKER_PATTERN_LEN],
    /// Nominal focal length in pixels.
    focal: f64,
    center: Vector2<f64>,
    long_side: f64,
    /// A first pose, from the dots and the nominal lens.
    pose: Pose,
}

impl View {
    fn new(size_m: [f64; 2], photo: &Photo, lights: &[usize; MARKER_PATTERN_LEN]) -> Option<Self> {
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
            lights: lights.map(|i| photo.lights[i].center),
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

/// The least-squares problem. Each unknown is stored as its distance from a starting value.
struct Fit {
    on_glass: [Point3<f64>; MARKER_PATTERN_LEN],
    views: Vec<View>,
}

impl Fit {
    fn markers(&self, unknowns: &DVector<f64>) -> [Point3<f64>; MARKER_PATTERN_LEN] {
        std::array::from_fn(|i| self.on_glass[i] + unknowns.fixed_rows::<3>(3 + 3 * i))
    }

    /// The expected range of every unknown.
    fn ranges(&self) -> DVector<f64> {
        let mut ranges = vec![FOCAL_SD, DISTORTION_SD, DISTORTION_SD];
        for _ in 0..MARKER_PATTERN_LEN {
            ranges.extend(MARKER_SD_M);
        }
        for view in &self.views {
            let center = CENTER_SD * view.long_side;
            ranges.extend([REFOCUS_SD, center, center]);
            ranges.extend([POSE_SD[0]; 3]);
            ranges.extend([POSE_SD[1]; 3]);
        }
        DVector::from_vec(ranges)
    }

    /// How far each point of `view`, the dots and then the lights, is from where the photo
    /// shows it, in pixels.
    fn view_misses(&self, index: usize, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        let view = &self.views[index];
        let own = unknowns.fixed_rows::<PER_PHOTO>(SHARED + PER_PHOTO * index);
        let focal = view.focal * (1.0 + unknowns[0] + own[0]);
        let center = view.center + own.fixed_rows::<2>(1);
        let rotation = Rotation3::new(own.fixed_rows::<3>(3).into_owned()) * view.pose.rotation;
        let translation = view.pose.translation + own.fixed_rows::<3>(6);
        let miss = |point: &Point3<f64>, pixel: &Point2<f64>| {
            let p = rotation * point.coords + translation;
            let n = p.xy() / p.z;
            let r2 = n.norm_squared();
            let bend = 1.0 + unknowns[1] * r2 + unknowns[2] * r2 * r2;
            pixel.coords - (focal * bend * n + center)
        };
        let markers = self.markers(unknowns);
        let dots = view.dots.iter().map(|(point, pixel)| miss(point, pixel));
        let lights = markers.iter().zip(&view.lights).map(|(m, p)| miss(m, p));
        dots.chain(lights).collect()
    }

    fn misses(&self, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        (0..self.views.len())
            .flat_map(|i| self.view_misses(i, unknowns))
            .collect()
    }

    /// The misses of one photo in units of their expected error.
    fn residuals(&self, index: usize, unknowns: &DVector<f64>) -> DVector<f64> {
        let dots = self.views[index].dots.len();
        let misses = self.view_misses(index, unknowns);
        let scaled = misses.iter().enumerate().flat_map(|(i, miss)| {
            let sd = if i < dots { DOT_SD_PX } else { LIGHT_SD_PX };
            [miss.x / sd, miss.y / sd]
        });
        DVector::from_iterator(2 * misses.len(), scaled)
    }

    fn cost(&self, unknowns: &DVector<f64>, ranges: &DVector<f64>) -> f64 {
        let photos: f64 = (0..self.views.len())
            .map(|i| self.residuals(i, unknowns).norm_squared())
            .sum();
        photos + unknowns.component_div(ranges).norm_squared()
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
            let own = SHARED + PER_PHOTO * index;
            let columns: Vec<usize> = (0..SHARED).chain(own..own + PER_PHOTO).collect();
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
        let ranges = self.ranges();
        let mut unknowns = DVector::zeros(ranges.len());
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

#[cfg(test)]
mod tests;
