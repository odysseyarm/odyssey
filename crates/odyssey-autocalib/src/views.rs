//! Puts several views of one screen together.
//!
//! [`Fit`] finds where each photo was taken from, where the markers are and, for a projected
//! picture, where its dots are, all at once. It also corrects the lens within what is known about
//! it. Phone photos and a depth camera both end here.

use std::collections::{BTreeMap, BTreeSet};

use nalgebra::{
    DMatrix, DVector, Dyn, Matrix2x3, Matrix3, OMatrix, Point2, Point3, Rotation3, U7, Vector2,
    Vector3,
};
use normal::Normal;

use crate::camera::Extrinsics;
use crate::pattern::Correspondence;

/// Beyond this many times its expected error, a dot's pull stops growing.
const DOT_PULL_LIMIT: f64 = 2.0;
/// Expected error of a light's center in pixels. Most of it is the light's housing, which looks
/// the same in every photo from one place.
const LIGHT_SD_PX: f64 = 0.5;

/// Expected distance of a marker from where its light appears on the glass, in meters: along
/// the glass and away from it.
pub(crate) const MARKER_SD_M: [f64; 3] = [0.1, 0.1, 0.03];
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

/// A camera's place: takes a point on the screen's plane to the camera's frame, x to the right,
/// y down and z forward.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pose {
    pub rotation: Rotation3<f64>,
    pub translation: Vector3<f64>,
}

impl Pose {
    /// How far to the side of the middle of a screen of `size_m` meters the camera is, in degrees.
    /// 0 is straight in front and positive is to the right.
    pub(crate) fn side_deg(&self, size_m: [f64; 2]) -> Option<f64> {
        let camera = self.camera();
        // The viewer's side of the screen is toward negative z.
        let angle = (camera.x - size_m[0] / 2.0).atan2(-camera.z);
        angle.is_finite().then(|| angle.to_degrees())
    }

    /// The camera's position in the screen's frame.
    pub(crate) fn camera(&self) -> Point3<f64> {
        Point3::from(-(self.rotation.inverse() * self.translation))
    }
}

/// How far a camera's lens may be from what is known about it, as the expected error of each part.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LensRange {
    /// Of the focal length, as a share of it.
    pub focal: f64,
    /// Of the two radial distortion terms.
    pub distortion: f64,
    /// Of the image center, as a share of the photo's longer side.
    pub center: f64,
    /// How much the focal length changes between photos, as a share of it.
    pub refocus: f64,
    /// How much the image center moves between photos, as a share of the longer side.
    pub stabilized: f64,
}

/// What one photo shows of the picture.
pub(crate) struct Shown<'a> {
    /// The dots, with pixels as a lens without distortion shows them.
    pub dots: &'a [Correspondence],
    /// Takes places in the picture to those pixels.
    pub homography: &'a Matrix3<f64>,
    /// What is known of the lens: focal length and image center in pixels.
    pub focal: f64,
    pub center: Vector2<f64>,
    pub size_px: (u32, u32),
}

/// What the fit uses of one photo.
#[derive(Debug, Clone)]
pub(crate) struct View {
    /// The dots it shows, by their index in [`Pattern::dots`](crate::pattern::Pattern::dots),
    /// with their pixels.
    dots: Vec<(usize, Point2<f64>)>,
    /// Nominal focal length in pixels.
    focal: f64,
    center: Vector2<f64>,
    long_side: f64,
    is_wide: bool,
    /// A first pose, from the dots and the nominal lens.
    pub pose: Pose,
    /// How many photos were taken from this place.
    pub from_here: usize,
    /// Takes the camera's frame to that of the camera which sees the lights. That is the same one
    /// in a phone. A depth camera sees them with its infrared one, and there a light's pixel is
    /// what this photo's lens would make of its ray.
    pub lights_from: Extrinsics,
}

impl View {
    pub(crate) fn new(size_m: [f64; 2], shown: &Shown<'_>) -> Option<Self> {
        let [width, height] = size_m;
        let (focal, center) = (shown.focal, shown.center);
        let to_camera = Matrix3::new(focal, 0.0, center.x, 0.0, focal, center.y, 0.0, 0.0, 1.0)
            .try_inverse()?
            * shown.homography
            * Matrix3::from_diagonal(&Vector3::new(width.recip(), height.recip(), 1.0));
        let (across, down) = shown.size_px;
        Some(Self {
            dots: shown.dots.iter().map(|c| (c.index, c.pixel)).collect(),
            focal,
            center,
            long_side: f64::from(across.max(down)),
            is_wide: across > down,
            pose: pose_of_plane(&to_camera)?,
            from_here: 1,
            lights_from: Extrinsics::identity(),
        })
    }
}

/// The dots that photos from numbered places show, by their index in the pattern.
pub(crate) fn dots_in<'a>(
    size_m: [f64; 2],
    photos: impl IntoIterator<Item = (usize, &'a [Correspondence])>,
) -> BTreeMap<usize, Dot> {
    let mut dots = BTreeMap::new();
    for (place, shown) in photos {
        for seen in shown {
            let next = dots.len();
            let dot = dots.entry(seen.index).or_insert_with(|| Dot {
                number: next,
                uv: seen.pattern,
                flat: Point3::new(seen.pattern.x * size_m[0], seen.pattern.y * size_m[1], 0.0),
                places: BTreeSet::new(),
            });
            dot.places.insert(place);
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
pub(crate) fn spread_deg(size_m: [f64; 2], views: &[View]) -> f64 {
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
pub(crate) struct Dot {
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
pub(crate) struct Marker {
    /// Where its rays first met, in meters.
    pub start: Point3<f64>,
    /// Its light's pixel in each photo, where the photo shows it.
    pub pixels: Vec<Option<Point2<f64>>>,
}

/// One camera as the unknowns have it.
pub(crate) struct Camera {
    /// Focal length in pixels.
    focal: f64,
    distortion: [f64; 2],
    center: Vector2<f64>,
    pub pose: Pose,
    lights_from: Extrinsics,
}

impl Camera {
    pub(crate) fn project(&self, point: &Point3<f64>) -> Point2<f64> {
        self.pixel(self.pose.rotation * point.coords + self.pose.translation)
    }

    /// The same for a light, see [`View::lights_from`].
    fn project_light(&self, point: &Point3<f64>) -> Point2<f64> {
        let here = self.pose.rotation * point.coords + self.pose.translation;
        self.pixel(self.lights_from.apply(&here))
    }

    /// Where a point in the camera's frame appears.
    fn pixel(&self, p: Vector3<f64>) -> Point2<f64> {
        let n = p.xy() / p.z;
        Point2::from(self.focal * self.bend(n.norm_squared()) * n + self.center)
    }

    fn bend(&self, r2: f64) -> f64 {
        1.0 + self.distortion[0] * r2 + self.distortion[1] * r2 * r2
    }

    /// Where the ray toward `pixel` starts and its direction, in the screen's frame.
    pub(crate) fn ray(&self, pixel: Point2<f64>) -> (Point3<f64>, Vector3<f64>) {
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
pub(crate) struct Fit {
    pub views: Vec<View>,
    pub dots: BTreeMap<usize, Dot>,
    /// Width and height of the picture in meters.
    pub size_m: [f64; 2],
    /// Whether the picture can be crooked and uneven, instead of a flat rectangle.
    pub free_dots: bool,
    pub markers: Vec<Marker>,
    pub lens: LensRange,
    /// Expected error of a dot in pixels.
    pub dot_sd: f64,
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

    pub(crate) fn unknowns(&self) -> usize {
        self.shared() + 3 * self.points()
    }

    /// How far a point is from its starting place.
    fn moved(&self, point: usize, unknowns: &DVector<f64>) -> Vector3<f64> {
        unknowns
            .fixed_rows::<3>(self.shared() + 3 * point)
            .into_owned()
    }

    pub(crate) fn marker_places(&self, unknowns: &DVector<f64>) -> Vec<Point3<f64>> {
        let first = self.first_marker();
        let markers = self.markers.iter().enumerate();
        markers
            .map(|(i, marker)| marker.start + self.moved(first + i, unknowns))
            .collect()
    }

    /// Where the dots are that were seen from enough places, with where the picture has them.
    pub(crate) fn measured_dots(&self, unknowns: &DVector<f64>) -> Vec<(Point2<f64>, Point3<f64>)> {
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

    pub(crate) fn camera(&self, index: usize, unknowns: &DVector<f64>) -> Camera {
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
            lights_from: view.lights_from,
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
        let lens = self.lens;
        let mut ranges = vec![lens.focal, lens.distortion, lens.distortion];
        ranges.extend([lens.center * self.views[0].long_side; 2]);
        for view in &self.views {
            let own = if view.is_wide == self.views[0].is_wide {
                lens.stabilized
            } else {
                lens.center.hypot(lens.stabilized)
            };
            let center = own * view.long_side;
            ranges.extend([lens.refocus, center, center]);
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
            .map(|light| light.pixel - camera.project_light(&light.place))
            .collect()
    }

    /// Expected error of a light's center in one photo, in pixels. All photos from one place
    /// together say as much about the light as one of them.
    fn light_sd(&self, index: usize) -> f64 {
        LIGHT_SD_PX * (self.views[index].from_here as f64).sqrt()
    }

    pub(crate) fn misses(&self, unknowns: &DVector<f64>) -> Vec<Vector2<f64>> {
        (0..self.views.len())
            .flat_map(|i| {
                let mut misses = self.dot_misses(i, unknowns);
                misses.extend(self.light_misses(i, unknowns));
                misses
            })
            .collect()
    }

    /// The typical error of a dot in pixels, unmoved by a few bad ones.
    pub(crate) fn typical_dot_miss(&self, unknowns: &DVector<f64>) -> f64 {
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
        crate::phone::median(&mut sizes).map_or(f64::INFINITY, |middle| 1.48 * middle / share)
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
    pub(crate) fn marker_error(&self, unknowns: &DVector<f64>) -> f64 {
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
        (largest * self.light_misfit(unknowns).max(1.0)).sqrt()
    }

    /// How much worse the lights fit than expected, as a mean square. It is about 1 if they fit as
    /// they should, and more if a marker isn't in the same place in every photo.
    pub(crate) fn light_misfit(&self, unknowns: &DVector<f64>) -> f64 {
        let (mut squares, mut shown) = (0.0, 0.0);
        for (index, view) in self.views.iter().enumerate() {
            for miss in self.light_misses(index, unknowns) {
                squares += (miss / self.light_sd(index)).norm_squared();
                shown += 2.0 / view.from_here as f64;
            }
        }
        squares / (shown - 3.0 * self.markers.len() as f64).max(1.0)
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
    pub(crate) fn run(&self) -> DVector<f64> {
        self.run_from(DVector::zeros(self.unknowns()))
    }

    pub(crate) fn run_from(&self, mut unknowns: DVector<f64>) -> DVector<f64> {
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
