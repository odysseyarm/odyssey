//! Fits lenses and poses to what the cameras saw, by least squares.

use std::sync::atomic::{AtomicBool, Ordering};

use nalgebra::{
    Cholesky, DMatrix, DVector, Isometry3, Matrix3, Matrix3x6, Rotation3, SMatrix, SVector,
    Translation3, UnitQuaternion, Vector2, Vector3, Vector6,
};

use crate::camera::{Camera, LENS};
use crate::geometry::homography;
use crate::{
    CalibrationError, MonoCalibration, Observation, Sensor, StereoCalibration, StereoView, Target,
};

/// How many numbers describe a pose: a turn and a shift.
const POSE: usize = 6;
/// Fewest views or pairs that say something about a lens.
const LEAST_VIEWS: usize = 3;
/// The search ends after this many steps, or when one improves the fit by less than this share.
const MOST_STEPS: usize = 300;
const LEAST_GAIN: f64 = 1e-12;
/// Fits only the focal length and the center of a [`Camera`].
const NO_DISTORTION: [f64; LENS] = [1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];

// ---- what a camera sees of the target ----------------------------------------------------------

/// A corner or circle of the target, in the target's frame or a camera's.
#[derive(Clone, Copy)]
struct Feature {
    center: Vector3<f64>,
    /// Two radii of a circle at a right angle. A chessboard corner has none.
    radii: Option<[Vector3<f64>; 2]>,
}

/// How a feature moves with `N` numbers.
struct FeatureChange<const N: usize> {
    center: SMatrix<f64, 3, N>,
    radii: [SMatrix<f64, 3, N>; 2],
}

fn features(target: &Target) -> Vec<Feature> {
    let radii = target
        .circle_radius()
        .map(|radius| [Vector3::x() * radius, Vector3::y() * radius]);
    target
        .points()
        .into_iter()
        .map(|[x, y]| Feature {
            center: Vector3::new(x, y, 0.0),
            radii,
        })
        .collect()
}

impl Feature {
    fn moved(&self, pose: &Isometry3<f64>) -> Self {
        Self {
            center: pose.rotation * self.center + pose.translation.vector,
            radii: self
                .radii
                .map(|radii| radii.map(|radius| pose.rotation * radius)),
        }
    }

    /// How this feature, already moved by `pose`, follows a small turn and shift of that pose.
    /// See [`changed`].
    fn by_pose(&self, pose: &Isometry3<f64>) -> FeatureChange<POSE> {
        let turned = self.center - pose.translation.vector;
        let mut center = Matrix3x6::zeros();
        center
            .fixed_view_mut::<3, 3>(0, 0)
            .copy_from(&-turned.cross_matrix());
        center
            .fixed_view_mut::<3, 3>(0, 3)
            .copy_from(&Matrix3::identity());
        let radii = self.radii.unwrap_or_default().map(|radius| {
            let mut change = Matrix3x6::zeros();
            change
                .fixed_view_mut::<3, 3>(0, 0)
                .copy_from(&-radius.cross_matrix());
            change
        });
        FeatureChange { center, radii }
    }

    /// The direction in which the camera sees the feature, or `None` if it is not in front.
    ///
    /// A corner is seen where it is. A circle looks like an ellipse, whose middle is not where the
    /// circle's center is seen. It follows from the circle's dual conic `C`, whose image has its
    /// middle at `C * z`.
    fn direction(&self) -> Option<Vector3<f64>> {
        let center = self.center;
        let direction = match self.radii {
            None => center,
            Some([a, b]) => center * center.z - a * a.z - b * b.z,
        };
        (center.z > 0.0 && direction.z > 0.0).then_some(direction)
    }

    fn direction_change<const N: usize>(&self, change: &FeatureChange<N>) -> SMatrix<f64, 3, N> {
        let Some([a, b]) = self.radii else {
            return change.center;
        };
        let squared = |v: &Vector3<f64>, by: &SMatrix<f64, 3, N>| by * v.z + v * by.row(2);
        squared(&self.center, &change.center)
            - squared(&a, &change.radii[0])
            - squared(&b, &change.radii[1])
    }
}

impl<const N: usize> FeatureChange<N> {
    fn turned(&self, rotation: &UnitQuaternion<f64>) -> Self {
        let rotation = rotation.to_rotation_matrix();
        Self {
            center: rotation.matrix() * self.center,
            radii: self.radii.map(|radius| rotation.matrix() * radius),
        }
    }
}

/// `pose` after a small turn `by[..3]` around the target's origin and a shift `by[3..]`.
fn changed(pose: &Isometry3<f64>, by: &Vector6<f64>) -> Isometry3<f64> {
    let turn = UnitQuaternion::from_scaled_axis(by.fixed_rows::<3>(0).into_owned());
    Isometry3::from_parts(
        Translation3::from(pose.translation.vector + by.fixed_rows::<3>(3)),
        turn * pose.rotation,
    )
}

// ---- least squares -----------------------------------------------------------------------------

/// Something that predicts pixels and can be changed a little to predict them better.
trait Fit: Sized {
    /// `None` if part of the target is not in front of a camera.
    fn normal(&self) -> Option<Normal>;
    fn cost(&self) -> Option<f64>;
    fn stepped(&self, step: &DVector<f64>) -> Self;
}

/// The normal equations of a least-squares problem.
struct Normal {
    matrix: DMatrix<f64>,
    gradient: DVector<f64>,
    cost: f64,
}

impl Normal {
    fn new(size: usize) -> Self {
        Self {
            matrix: DMatrix::zeros(size, size),
            gradient: DVector::zeros(size),
            cost: 0.0,
        }
    }

    /// Adds one pixel error that depends on two groups of numbers, each given with its place.
    fn add<const A: usize, const B: usize>(
        &mut self,
        error: &Vector2<f64>,
        (at_a, a): (usize, &SMatrix<f64, 2, A>),
        (at_b, b): (usize, &SMatrix<f64, 2, B>),
    ) {
        let across = a.tr_mul(b);
        let mut block = self.matrix.fixed_view_mut::<A, A>(at_a, at_a);
        block += a.tr_mul(a);
        let mut block = self.matrix.fixed_view_mut::<B, B>(at_b, at_b);
        block += b.tr_mul(b);
        let mut block = self.matrix.fixed_view_mut::<A, B>(at_a, at_b);
        block += across;
        let mut block = self.matrix.fixed_view_mut::<B, A>(at_b, at_a);
        block += across.transpose();
        let mut part = self.gradient.fixed_rows_mut::<A>(at_a);
        part += a.tr_mul(error);
        let mut part = self.gradient.fixed_rows_mut::<B>(at_b);
        part += b.tr_mul(error);
        self.cost += error.norm_squared();
    }

    /// The step to the best fit, shortened by `damping`.
    fn step(&self, damping: f64) -> Option<DVector<f64>> {
        let mut damped = self.matrix.clone();
        for i in 0..damped.nrows() {
            // Numbers that are held fixed have an empty row and must stay solvable.
            damped[(i, i)] += (damping * self.matrix[(i, i)]).max(f64::MIN_POSITIVE.sqrt());
        }
        Some(-Cholesky::new(damped)?.solve(&self.gradient))
    }
}

/// Levenberg-Marquardt: long steps while they help, shorter ones when they do not.
fn minimize<F: Fit>(mut fit: F, cancel: &AtomicBool) -> Result<F, CalibrationError> {
    let mut damping = 1e-3;
    for _ in 0..MOST_STEPS {
        if cancel.load(Ordering::Relaxed) {
            return Err(CalibrationError::Cancelled);
        }
        let normal = fit.normal().ok_or(CalibrationError::NoFit)?;
        loop {
            let better = normal.step(damping).and_then(|step| {
                let next = fit.stepped(&step);
                let cost = next.cost().filter(|cost| *cost < normal.cost)?;
                Some((next, cost))
            });
            if let Some((next, cost)) = better {
                fit = next;
                damping = f64::max(damping * 0.2, 1e-12);
                if normal.cost - cost <= LEAST_GAIN * normal.cost {
                    return Ok(fit);
                }
                break;
            }
            damping *= 5.0;
            if damping > 1e12 {
                return Ok(fit);
            }
        }
    }
    Ok(fit)
}

// ---- one camera --------------------------------------------------------------------------------

struct MonoFit<'a> {
    camera: Camera,
    /// Which of the camera's numbers are fitted, as ones and zeros.
    free: SVector<f64, LENS>,
    poses: Vec<Isometry3<f64>>,
    features: &'a [Feature],
    views: &'a [Vec<Vector2<f64>>],
}

impl Fit for MonoFit<'_> {
    fn normal(&self) -> Option<Normal> {
        let mut normal = Normal::new(LENS + POSE * self.poses.len());
        for (index, (pose, view)) in self.poses.iter().zip(self.views).enumerate() {
            for (feature, seen) in self.features.iter().zip(view) {
                let feature = feature.moved(pose);
                let (pixel, by_direction, mut by_lens) =
                    self.camera.project_and_derive(&feature.direction()?);
                for (mut column, free) in by_lens.column_iter_mut().zip(self.free.iter()) {
                    column *= *free;
                }
                let by_pose = by_direction * feature.direction_change(&feature.by_pose(pose));
                normal.add(
                    &(pixel - seen),
                    (0, &by_lens),
                    (LENS + POSE * index, &by_pose),
                );
            }
        }
        normal.cost.is_finite().then_some(normal)
    }

    fn cost(&self) -> Option<f64> {
        self.view_costs().map(|costs| costs.iter().sum())
    }

    fn stepped(&self, step: &DVector<f64>) -> Self {
        Self {
            camera: self.camera.changed(&step.fixed_rows::<LENS>(0).into()),
            poses: stepped_poses(&self.poses, step, LENS),
            ..*self
        }
    }
}

impl MonoFit<'_> {
    /// Squared pixel errors of each view.
    fn view_costs(&self) -> Option<Vec<f64>> {
        self.poses
            .iter()
            .zip(self.views)
            .map(|(pose, view)| view_cost(&self.camera, pose, self.features, view))
            .collect()
    }
}

fn stepped_poses(
    poses: &[Isometry3<f64>],
    step: &DVector<f64>,
    start: usize,
) -> Vec<Isometry3<f64>> {
    poses
        .iter()
        .enumerate()
        .map(|(i, pose)| changed(pose, &step.fixed_rows::<POSE>(start + POSE * i).into()))
        .collect()
}

fn view_cost(
    camera: &Camera,
    pose: &Isometry3<f64>,
    features: &[Feature],
    view: &[Vector2<f64>],
) -> Option<f64> {
    let mut cost = 0.0;
    for (feature, seen) in features.iter().zip(view) {
        let direction = feature.moved(pose).direction()?;
        cost += (camera.project(&direction) - seen).norm_squared();
    }
    cost.is_finite().then_some(cost)
}

pub(crate) fn mono(
    views: &[Observation],
    target: &Target,
    sensor: Sensor,
    cancel: &AtomicBool,
) -> Result<MonoCalibration, CalibrationError> {
    target.validate()?;
    if views.len() < LEAST_VIEWS {
        return Err(CalibrationError::InvalidInput(
            "capture at least three different target poses",
        ));
    }
    let features = features(target);
    let views = checked(views, &features)?;
    let (width, height) = sensor.resolution();
    let size = Vector2::new(f64::from(width), f64::from(height));
    let camera = first_camera(&features, &views, &size)?;
    let poses = views
        .iter()
        .map(|view| first_pose(&camera, &features, view))
        .collect::<Option<_>>()
        .ok_or(CalibrationError::NoFit)?;
    // fx, fy, cx, cy, k1, k2, p1, p2, k3
    let free = match target.circle_radius() {
        None => [1.0; LENS],
        Some(_) if sensor.bends_circles() => [1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0],
        Some(_) => NO_DISTORTION,
    };
    // The lens is found without distortion first, because far from the answer the two mix.
    let plain = minimize(
        MonoFit {
            camera,
            free: NO_DISTORTION.into(),
            poses,
            features: &features,
            views: &views,
        },
        cancel,
    )?;
    let fit = minimize(
        MonoFit {
            free: free.into(),
            ..plain
        },
        cancel,
    )?;
    let costs = fit.view_costs().ok_or(CalibrationError::NoFit)?;
    let points = features.len() as f64;
    let Camera {
        focal,
        center,
        distortion,
    } = fit.camera;
    if focal.min() <= 0.0 {
        return Err(CalibrationError::NoFit);
    }
    Ok(MonoCalibration {
        sensor,
        matrix: [
            focal.x, 0.0, center.x, 0.0, focal.y, center.y, 0.0, 0.0, 1.0,
        ],
        distortion,
        rms: (costs.iter().sum::<f64>() / (points * costs.len() as f64)).sqrt(),
        view_errors: costs.iter().map(|cost| (cost / points).sqrt()).collect(),
    })
}

/// The views' points, if each view has all of the target's.
fn checked(
    views: &[Observation],
    features: &[Feature],
) -> Result<Vec<Vec<Vector2<f64>>>, CalibrationError> {
    views
        .iter()
        .map(|view| {
            let finite = view.image.iter().flatten().all(|value| value.is_finite());
            (finite && view.image.len() == features.len())
                .then(|| view.image.iter().copied().map(Vector2::from).collect())
                .ok_or(CalibrationError::InvalidInput(
                    "incomplete or nonfinite target observations",
                ))
        })
        .collect()
}

/// A camera without distortion that roughly explains the views (Zhang's method, with the lens in
/// the middle of the picture).
fn first_camera(
    features: &[Feature],
    views: &[Vec<Vector2<f64>>],
    size: &Vector2<f64>,
) -> Result<Camera, CalibrationError> {
    let center = (size - Vector2::repeat(1.0)) / 2.0;
    // In units of the picture's width, all numbers below are of similar size.
    let unit = size.x;
    let mut normal = nalgebra::Matrix2::zeros();
    let mut right = Vector2::zeros();
    for view in views {
        let seen: Vec<_> = view.iter().map(|pixel| (pixel - center) / unit).collect();
        let map = homography(&flat(features), &seen).ok_or(CalibrationError::NoFit)?;
        let map = map / map.fixed_view::<3, 2>(0, 0).norm();
        let (a, b) = (map.column(0), map.column(1));
        // The target's two axes stay at a right angle and equally long. That gives two equations
        // for the unknown 1 / fx² and 1 / fy².
        for (row, value) in [
            (Vector2::new(a.x * b.x, a.y * b.y), -a.z * b.z),
            (
                Vector2::new(a.x * a.x - b.x * b.x, a.y * a.y - b.y * b.y),
                b.z * b.z - a.z * a.z,
            ),
        ] {
            normal += row * row.transpose();
            right += row * value;
        }
    }
    let focal = normal
        .try_inverse()
        .map(|inverse| (inverse * right).map(|value| value.sqrt().recip()))
        // Views straight from the front say nothing about the focal length.
        .filter(|focal| focal.iter().all(|value| (0.1..=20.0).contains(value)))
        .unwrap_or_else(|| Vector2::repeat(1.0));
    Ok(Camera {
        focal: focal * unit,
        center,
        distortion: [0.0; 5],
    })
}

fn flat(features: &[Feature]) -> Vec<Vector2<f64>> {
    features.iter().map(|feature| feature.center.xy()).collect()
}

/// Roughly where the target was for one view.
fn first_pose(
    camera: &Camera,
    features: &[Feature],
    view: &[Vector2<f64>],
) -> Option<Isometry3<f64>> {
    let seen: Vec<_> = view.iter().map(|pixel| camera.undistort(pixel)).collect();
    let map = homography(&flat(features), &seen)?;
    let scale = 2.0 / (map.column(0).norm() + map.column(1).norm());
    // Both signs give the same picture, but only one has the target in front of the camera.
    let map = map * scale.copysign(map[(2, 2)]);
    let (x, y) = (map.column(0).into_owned(), map.column(1).into_owned());
    let axes = Matrix3::from_columns(&[x, y, x.cross(&y)]).svd(true, true);
    let rotation = Rotation3::from_matrix_unchecked(axes.u? * axes.v_t?);
    Some(Isometry3::from_parts(
        Translation3::from(map.column(2).into_owned()),
        UnitQuaternion::from_rotation_matrix(&rotation),
    ))
}

// ---- two cameras -------------------------------------------------------------------------------

struct StereoFit<'a> {
    wide: Camera,
    near: Camera,
    /// From the wide-field camera's frame to the near-field camera's.
    between: Isometry3<f64>,
    /// From the target's frame to the wide-field camera's.
    poses: Vec<Isometry3<f64>>,
    features: &'a [Feature],
    /// Wide-field and near-field view of each pose.
    pairs: &'a [[Vec<Vector2<f64>>; 2]],
}

impl Fit for StereoFit<'_> {
    fn normal(&self) -> Option<Normal> {
        let mut normal = Normal::new(POSE + POSE * self.poses.len());
        let nothing = SMatrix::<f64, 2, POSE>::zeros();
        for (index, (pose, [wide, near])) in self.poses.iter().zip(self.pairs).enumerate() {
            let place = POSE + POSE * index;
            for ((feature, seen_wide), seen_near) in self.features.iter().zip(wide).zip(near) {
                let in_wide = feature.moved(pose);
                let by_pose = in_wide.by_pose(pose);
                let (pixel, by_direction, _) = self.wide.project_and_derive(&in_wide.direction()?);
                normal.add(
                    &(pixel - seen_wide),
                    (0, &nothing),
                    (place, &(by_direction * in_wide.direction_change(&by_pose))),
                );
                let in_near = in_wide.moved(&self.between);
                let by_between = in_near.by_pose(&self.between);
                let by_pose = by_pose.turned(&self.between.rotation);
                let (pixel, by_direction, _) = self.near.project_and_derive(&in_near.direction()?);
                normal.add(
                    &(pixel - seen_near),
                    (0, &(by_direction * in_near.direction_change(&by_between))),
                    (place, &(by_direction * in_near.direction_change(&by_pose))),
                );
            }
        }
        normal.cost.is_finite().then_some(normal)
    }

    fn cost(&self) -> Option<f64> {
        let mut cost = 0.0;
        for (pose, [wide, near]) in self.poses.iter().zip(self.pairs) {
            cost += view_cost(&self.wide, pose, self.features, wide)?;
            cost += view_cost(&self.near, &(self.between * pose), self.features, near)?;
        }
        Some(cost)
    }

    fn stepped(&self, step: &DVector<f64>) -> Self {
        Self {
            between: changed(&self.between, &step.fixed_rows::<POSE>(0).into()),
            poses: stepped_poses(&self.poses, step, POSE),
            ..*self
        }
    }
}

pub(crate) fn stereo(
    views: &[StereoView],
    target: &Target,
    wide: &MonoCalibration,
    near: &MonoCalibration,
    cancel: &AtomicBool,
) -> Result<StereoCalibration, CalibrationError> {
    target.validate()?;
    if (wide.sensor, near.sensor) != (Sensor::Paj7025WideField, Sensor::Paj7025NearField) {
        return Err(CalibrationError::InvalidInput(
            "only a wide-field and a near-field PAJ7025 make a pair",
        ));
    }
    if views.len() < LEAST_VIEWS {
        return Err(CalibrationError::InvalidInput(
            "at least three paired poses are required",
        ));
    }
    let features = features(target);
    let (wide, near) = (wide.camera(), near.camera());
    let (wide_views, near_views): (Vec<_>, Vec<_>) = views
        .iter()
        .cloned()
        .map(|view| (view.wide, view.near))
        .unzip();
    let wide_views = checked(&wide_views, &features)?;
    let near_views = checked(&near_views, &features)?;
    let wide_poses = poses(&wide, &features, &wide_views, cancel)?;
    let near_poses = poses(&near, &features, &near_views, cancel)?;
    let pairs: Vec<_> = wide_views
        .into_iter()
        .zip(near_views)
        .map(|(wide, near)| [wide, near])
        .collect();
    // Each pair alone says how the cameras sit. The search starts with the one that explains all
    // pairs best.
    let start = wide_poses
        .iter()
        .zip(&near_poses)
        .map(|(in_wide, in_near)| StereoFit {
            wide,
            near,
            between: in_near * in_wide.inverse(),
            poses: wide_poses.clone(),
            features: &features,
            pairs: &pairs,
        })
        .filter_map(|fit| Some((fit.cost()?, fit)))
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, fit)| fit)
        .ok_or(CalibrationError::NoFit)?;
    let fit = minimize(start, cancel)?;
    let cost = fit.cost().ok_or(CalibrationError::NoFit)?;
    let rotation = fit.between.rotation.to_rotation_matrix();
    let mut row_major = [0.0; 9];
    row_major.copy_from_slice(rotation.matrix().transpose().as_slice());
    Ok(StereoCalibration {
        rotation: row_major,
        translation: fit.between.translation.vector.into(),
        rms: (cost / (2 * features.len() * pairs.len()) as f64).sqrt(),
        captures: pairs.len(),
    })
}

/// Where the target was for each view, seen by a camera whose lens is known.
fn poses(
    camera: &Camera,
    features: &[Feature],
    views: &[Vec<Vector2<f64>>],
    cancel: &AtomicBool,
) -> Result<Vec<Isometry3<f64>>, CalibrationError> {
    let poses = views
        .iter()
        .map(|view| first_pose(camera, features, view))
        .collect::<Option<_>>()
        .ok_or(CalibrationError::NoFit)?;
    let fit = MonoFit {
        camera: *camera,
        free: SVector::zeros(),
        poses,
        features,
        views,
    };
    Ok(minimize(fit, cancel)?.poses)
}
