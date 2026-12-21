//! Manual calibration from tracker rays and known display aim points.

use nalgebra::{
    DMatrix, DVector, Isometry3, Matrix3, Point2, Point3, Rotation3, Translation3, UnitQuaternion,
    Vector2, Vector3,
};
use odyssey_common::ScreenCalibration;

/// Six screen locations used to place the tracker markers, in numbered order.
pub const TICKS: [[f64; 2]; 6] = [
    [0.2, 0.0],
    [0.5, 0.0],
    [0.8, 0.0],
    [0.2, 1.0],
    [0.5, 1.0],
    [0.8, 1.0],
];

/// The final three targets check the solution independently.
pub const TARGETS: [[f64; 2]; 15] = [
    [0.12, 0.12],
    [0.50, 0.12],
    [0.88, 0.12],
    [0.12, 0.50],
    [0.50, 0.50],
    [0.88, 0.50],
    [0.12, 0.88],
    [0.50, 0.88],
    [0.88, 0.88],
    [0.30, 0.30],
    [0.70, 0.30],
    [0.30, 0.70],
    [0.70, 0.70],
    [0.50, 0.35],
    [0.50, 0.65],
];

/// One known display target and its six unordered normalized camera rays.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Display UV target, with origin at top left.
    pub target: Point2<f64>,
    /// Undistorted near-field camera ray coordinates `(x/z, y/z)`.
    pub markers: [Point2<f64>; 6],
}

/// How well a fit agrees with its aims.
///
/// It compares the fit with the aims it came from and with the aims it was checked against. Every grade can be saved. Very poor means the aims were eyeballed or unsteady, and the
/// result may aim far off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Quality {
    VeryPoor,
    Poor,
    Acceptable,
    Good,
}

/// Grade limits for one measure, from best to worst. Past `poor` is very poor.
struct Limits {
    good: f64,
    acceptable: f64,
    poor: f64,
}

/// RMS error per marker, in rays, of the six marker views against one pose.
const POSE: Limits = Limits {
    good: 0.002,
    acceptable: 0.004,
    poor: 0.01,
};
/// Held-out aiming error in millimeters, for a screen 1.2 m wide.
const CHECK_MM: Limits = Limits {
    good: 6.0,
    acceptable: 15.0,
    poor: 50.0,
};
/// RMS distance of the aims from one sight line, in meters.
const LINE_M: Limits = Limits {
    good: 0.008,
    acceptable: 0.015,
    poor: 0.04,
};
/// Past these a fit says nothing useful, so it is refused.
const POSE_RMS_LIMIT: f64 = 0.03;
const CHECK_MM_LIMIT: f64 = 250.0;
/// Training aims may stray this far from their common sight line, in meters RMS.
const SIGHT_LINE_RMS_M: f64 = 0.6;

fn grade(value: f64, limits: &Limits, scale: f64) -> Quality {
    if value <= limits.good * scale {
        Quality::Good
    } else if value <= limits.acceptable * scale {
        Quality::Acceptable
    } else if value <= limits.poor * scale {
        Quality::Poor
    } else {
        Quality::VeryPoor
    }
}

/// Screen and ATS zero estimated from steady aims.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub screen: ScreenCalibration<f32>,
    pub zero: Isometry3<f32>,
    /// Root-mean-square held-out aiming error, in millimeters.
    pub validation_mm: f64,
    pub quality: Quality,
    /// How far the fit moved the entered sight offset, in millimeters. `None` without one.
    pub sight_shift_mm: Option<f64>,
}

impl Fit {
    /// Scales the screen and sight offset by `k`, for a fit made with a guessed screen size.
    #[must_use]
    pub fn rescaled(mut self, k: f32) -> Self {
        self.screen.homography[(0, 0)] /= k;
        self.screen.homography[(1, 1)] /= k;
        for p in &mut self.screen.object_points {
            p.coords *= k;
        }
        self.zero.translation.vector *= k;
        self
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum FitError {
    #[error("Use a flat display and hold steady at each target.")]
    Input,
    #[error("Match the six marker guides and keep the tracker within 45° of level.")]
    Layout,
    #[error("Tilt the tracker both ways when prompted. Using different distances also helps.")]
    Motion,
    #[error("The marker views disagree. Check the marker positions and hold still at each target.")]
    Inconsistent,
    #[error("The marker views disagree: {0}.")]
    Mismatch(String),
    #[error("Check error: {0:.1} mm. Check the marker positions and try again.")]
    Validation(f64),
}

type Points = [Point2<f64>; 6];

#[derive(Clone, Copy)]
struct Geometry {
    markers: Points,
    origin: Vector3<f64>,
    direction: Vector3<f64>,
    sight: Option<[f64; 2]>,
    /// Where the display says each marker is, which holds the markers while the aims cannot.
    anchors: Option<Points>,
}

#[derive(Clone, Copy)]
struct View {
    rays: Points,
    hit: Point2<f64>,
    screen_to_camera: Rotation3<f64>,
    depth: f64,
}

fn center(points: &Points) -> Vector2<f64> {
    points.iter().map(|p| p.coords).sum::<Vector2<f64>>() / 6.0
}

fn cyclic(points: &Points) -> [usize; 6] {
    let c = center(points);
    let angle = |i: usize| (points[i].y - c.y).atan2(points[i].x - c.x);
    let mut indices = [0, 1, 2, 3, 4, 5];
    indices.sort_unstable_by(|&a, &b| angle(a).total_cmp(&angle(b)));
    indices
}

// Perspective preserves the six markers' cyclic order about their center. A similarity
// fit picks the starting corner and seeds depth and roll, not the final perspective pose.
fn initial_view(markers: &Points, sample: &Sample, hit: Point2<f64>) -> Result<View, FitError> {
    let order = cyclic(markers);
    let image = cyclic(&sample.markers);
    let (c, d) = (center(markers), center(&sample.markers));
    let energy: f64 = markers.iter().map(|m| (m.coords - c).norm_squared()).sum();
    let mut best = None;
    let mut best_error = 0.15;
    for shift in 0..6 {
        let mut rays = [Point2::origin(); 6];
        let mut dot = 0.0;
        let mut cross = 0.0;
        for (i, &index) in order.iter().enumerate() {
            rays[index] = sample.markers[image[(i + shift) % 6]];
            let p = markers[index].coords - c;
            let q = rays[index].coords - d;
            dot += p.dot(&q);
            cross += p.perp(&q);
        }
        let roll = cross.atan2(dot);
        if roll.abs() > 45_f64.to_radians() {
            continue;
        }
        let rotation = Rotation3::from_axis_angle(&Vector3::z_axis(), roll);
        let depth = energy / dot.hypot(cross);
        let error = markers
            .iter()
            .zip(rays)
            .map(|(p, q)| {
                let projected = rotation * (p.coords - c).push(0.0);
                (projected.xy() - depth * (q.coords - d)).norm_squared()
            })
            .sum::<f64>()
            / energy;
        if error < best_error {
            best_error = error;
            best = Some(View {
                rays,
                hit,
                screen_to_camera: rotation,
                depth,
            });
        }
    }
    best.ok_or(FitError::Layout)
}

impl Sample {
    /// Estimates tracker tilt in degrees (right positive) and distance in meters for live
    /// guidance. Returns `None` if the rays do not match the supplied marker layout in meters.
    pub fn pose_hint(&self, markers: &Points) -> Option<(f64, f64)> {
        let view = initial_view(markers, self, Point2::origin()).ok()?;
        Some((
            -view.screen_to_camera.euler_angles().2.to_degrees(),
            view.depth,
        ))
    }
}

// The sight hits the target at camera depth d. This eliminates camera translation:
// each marker is the hit plus the rotated physical displacement from target to marker.
fn project(geometry: &Geometry, view: &View, i: usize) -> (Vector3<f64>, Vector3<f64>) {
    let delta = view.screen_to_camera * (geometry.markers[i] - view.hit).push(0.0);
    (
        delta,
        delta + geometry.origin + geometry.direction * view.depth,
    )
}

fn cost(geometry: &Geometry, views: &[View]) -> f64 {
    let mut sum = 0.0;
    for view in views {
        if view.depth <= 0.0 || view.screen_to_camera[(2, 2)] <= 0.0 {
            return f64::INFINITY;
        }
        for (i, ray) in view.rays.iter().enumerate() {
            let (_, q) = project(geometry, view, i);
            if q.z <= 0.0 {
                return f64::INFINITY;
            }
            sum += (q.xy() / q.z - ray.coords).norm_squared();
        }
    }
    sum
}

/// How strongly the entered sight offset holds the fitted one, as the squared ratio of the ray
/// error the fit tolerates (0.02) to the offset error it tolerates (0.01 m). A sight offset left
/// free trades against the marker positions, and a replay of a real calibration fit equally well
/// with the origin held at the measured value.
const SIGHT_WEIGHT: f64 = (0.02 / 0.01) * (0.02 / 0.01);

/// How strongly each marker is held to its anchor, as the squared ratio of the ray error the
/// fit tolerates (0.02) to the marker error it tolerates (0.05 m). Without it a shift of all
/// six markers trades off against the sight line's angle and the fit can slide a long way.
const MARKER_WEIGHT: f64 = (0.02 / 0.05) * (0.02 / 0.05);

fn prior_cost(geometry: &Geometry) -> f64 {
    let sight = geometry.sight.map_or(0.0, |sight| {
        SIGHT_WEIGHT
            * ((geometry.origin.x - sight[0]).powi(2) + (geometry.origin.y - sight[1]).powi(2))
    });
    let markers = geometry.anchors.map_or(0.0, |anchors| {
        MARKER_WEIGHT
            * geometry
                .markers
                .iter()
                .zip(anchors)
                .map(|(m, a)| (m - a).norm_squared())
                .sum::<f64>()
    });
    sight + markers
}

const LINE: usize = 12;
const SHARED: usize = LINE + 4;

// A check can move its own hit and pose, but must never influence the marker layout or sight.
/// Returns the RMS error per marker in rays.
fn refine(geometry: &mut Geometry, views: &mut [View]) -> Result<f64, FitError> {
    let check = views.len() == 1;
    let base = if check { 2 } else { SHARED };
    let n = base + 4 * views.len();
    let mut normal = DMatrix::<f64>::zeros(n, n);
    let mut rhs = DVector::<f64>::zeros(n);
    let mut trial = views.to_vec();
    let mut loss = cost(geometry, views) + prior_cost(geometry);
    let mut damping = 1e-3;
    for _ in 0..60 {
        normal.fill(0.0);
        rhs.fill(0.0);
        for (k, view) in views.iter().enumerate() {
            let j = base + 4 * k;
            let r = view.screen_to_camera.matrix();
            for (i, ray) in view.rays.iter().enumerate() {
                let (delta, q) = project(geometry, view, i);
                for axis in 0..2 {
                    let prediction = q[axis] / q.z;
                    let mut gradient = Vector3::zeros();
                    gradient[axis] = 1.0 / q.z;
                    gradient.z = -prediction / q.z;
                    let angular = delta.cross(&gradient);
                    let sign = if check { -1.0 } else { 1.0 };
                    let m = if check { 0 } else { i * 2 };
                    let derivatives = [
                        (j, angular.x),
                        (j + 1, angular.y),
                        (j + 2, angular.z),
                        (j + 3, gradient.dot(&geometry.direction)),
                        (m, sign * gradient.dot(&r.column(0))),
                        (m + 1, sign * gradient.dot(&r.column(1))),
                        (LINE + axis, gradient[axis]),
                        (LINE + axis + 2, gradient[axis] * view.depth),
                    ];
                    let row = if check {
                        &derivatives[..6]
                    } else {
                        &derivatives[..]
                    };
                    for &(a, da) in row {
                        rhs[a] += da * (ray[axis] - prediction);
                        for &(b, db) in row {
                            normal[(a, b)] += da * db;
                        }
                    }
                }
            }
        }
        if let (false, Some(anchors)) = (check, geometry.anchors) {
            for (i, anchor) in anchors.iter().enumerate() {
                for axis in 0..2 {
                    normal[(2 * i + axis, 2 * i + axis)] += MARKER_WEIGHT;
                    rhs[2 * i + axis] += MARKER_WEIGHT * (anchor[axis] - geometry.markers[i][axis]);
                }
            }
        }
        if let (false, Some(sight)) = (check, geometry.sight) {
            for axis in 0..2 {
                normal[(LINE + axis, LINE + axis)] += SIGHT_WEIGHT;
                rhs[LINE + axis] += SIGHT_WEIGHT * (sight[axis] - geometry.origin[axis]);
            }
        }
        for i in 0..n {
            normal[(i, i)] += damping * normal[(i, i)].max(1e-12);
        }
        let factor = normal.cholesky().ok_or(FitError::Motion)?;
        factor.solve_mut(&mut rhs);
        normal = factor.unpack_dirty();
        let step = &rhs;
        if step.norm() < 1e-9 {
            break;
        }
        let mut candidate = *geometry;
        trial.copy_from_slice(views);
        if check {
            trial[0].hit += step.fixed_rows::<2>(0);
        } else {
            for (i, point) in candidate.markers.iter_mut().enumerate() {
                *point += step.fixed_rows::<2>(2 * i);
            }
            for i in 0..2 {
                candidate.origin[i] += step[LINE + i];
                candidate.direction[i] += step[LINE + 2 + i];
            }
        }
        for (k, view) in trial.iter_mut().enumerate() {
            let j = base + 4 * k;
            view.screen_to_camera =
                Rotation3::new(step.fixed_rows::<3>(j).into_owned()) * view.screen_to_camera;
            view.depth += step[j + 3];
        }
        let next = cost(&candidate, &trial) + prior_cost(&candidate);
        if next < loss {
            *geometry = candidate;
            views.copy_from_slice(&trial);
            loss = next;
            damping = (damping * 0.3).max(1e-10);
        } else {
            damping *= 10.0;
        }
    }
    let rms = ((loss - prior_cost(geometry)).max(0.0) / (views.len() as f64 * 6.0)).sqrt();
    if !rms.is_finite() {
        return Err(FitError::Mismatch(
            "the marker views could not be matched at all, so keep all six markers in view".into(),
        ));
    }
    Ok(rms)
}

// The tracker rolls both ways. Distances may all be alike: that only makes the sight line
// less certain, and the independent checks reject a fit that is off.
fn moves_enough(views: &[View]) -> bool {
    views.iter().any(|v| v.screen_to_camera[(1, 0)] > 0.2)
        && views.iter().any(|v| v.screen_to_camera[(1, 0)] < -0.2)
}

/// Estimates the screen and sight line in meters from 12 aims and three independent checks.
///
/// # Errors
///
/// Returns an error for ambiguous geometry, insufficient motion, and inconsistent marker or
/// aim observations.
pub fn solve(
    size_m: [f64; 2],
    ticks: Points,
    sight: Option<[f64; 2]>,
    margin_m: f64,
    samples: &[Sample],
) -> Result<Fit, FitError> {
    tracing::info!(
        ?size_m,
        ?ticks,
        ?sight,
        margin_m,
        "Manual calibration fit starts"
    );
    for (i, sample) in samples.iter().enumerate() {
        tracing::info!(i, target = ?sample.target, rays = ?sample.markers, "Manual calibration aim");
    }
    // A free fit is the most accurate when the aims are good. When it lands somewhere impossible,
    // holding the markers near the display's own positions removes the slide that shifting all
    // six trades against the sight line's angle.
    let mut result = fit(size_m, ticks, sight, margin_m, false, samples);
    if matches!(result, Err(FitError::Mismatch(_)))
        && let Ok(anchored) = fit(size_m, ticks, sight, margin_m, true, samples)
    {
        tracing::info!("Manual calibration needed the markers held to the display");
        result = Ok(anchored);
    }
    match &result {
        Ok(fit) => tracing::info!(
            quality = ?fit.quality,
            validation_mm = fit.validation_mm,
            sight_shift_mm = ?fit.sight_shift_mm,
            zero = ?fit.zero,
            "Manual calibration fit done"
        ),
        Err(error) => tracing::warn!(%error, "Manual calibration fit failed"),
    }
    result
}

fn fit(
    size_m: [f64; 2],
    ticks: Points,
    sight: Option<[f64; 2]>,
    margin_m: f64,
    anchored: bool,
    samples: &[Sample],
) -> Result<Fit, FitError> {
    if samples.len() != TARGETS.len()
        || !size_m.iter().all(|d| (0.01..=100.0).contains(d))
        || samples
            .iter()
            .any(|s| !s.target.iter().all(|x| (0.0..=1.0).contains(x)))
    {
        return Err(FitError::Input);
    }
    let meters = |uv: Point2<f64>| Point2::new(uv.x * size_m[0], uv.y * size_m[1]);
    // Markers taped outside the display edge sit `margin_m` beyond the tick that was snapped to it.
    let anchor = |tick: Point2<f64>| {
        let outward = |t: f64, extent: f64| {
            if t <= 0.0 {
                -margin_m
            } else if t >= 1.0 {
                extent + margin_m
            } else {
                t * extent
            }
        };
        Point2::new(outward(tick.x, size_m[0]), outward(tick.y, size_m[1]))
    };
    let anchors = ticks.map(anchor);
    let mut geometry = Geometry {
        markers: anchors,
        origin: sight.map_or_else(Vector3::zeros, |[x, y]| Vector3::new(x, y, 0.0)),
        direction: Vector3::z(),
        sight,
        anchors: anchored.then_some(anchors),
    };
    let (training, checks) = samples.split_at(samples.len() - 3);
    let mut views = training
        .iter()
        .map(|s| initial_view(&geometry.markers, s, meters(s.target)))
        .collect::<Result<Vec<_>, _>>()?;
    if !moves_enough(&views) {
        return Err(FitError::Motion);
    }
    let pose_rms = refine(&mut geometry, &mut views)?;
    if pose_rms > POSE_RMS_LIMIT {
        return Err(FitError::Mismatch(
            "the six markers did not fit one tracker pose, so hold steadier at each target".into(),
        ));
    }
    // A guessed size scales every length, so the limits grow with a screen wider than the 1.2 m they were set on.
    let scale = (size_m[0] / 1.2).max(1.0);
    tracing::info!(
        pose_rms,
        origin = ?geometry.origin,
        direction = ?geometry.direction,
        markers = ?geometry.markers,
        depths = ?views.iter().map(|v| v.depth).collect::<Vec<_>>(),
        "Manual calibration training fit"
    );
    let sight_mm = 1000.0 * geometry.origin.norm();
    let aim_slope = geometry.direction.xy().norm();
    let marker_mm = geometry
        .markers
        .iter()
        .zip(anchors)
        .map(|(p, anchor)| 1000.0 * (p - anchor).norm())
        .fold(0.0, f64::max);
    if sight_mm > 350.0 * scale {
        return Err(FitError::Mismatch(format!(
            "the fit put the sight {sight_mm:.0} mm from the tracker, so aim from different distances"
        )));
    }
    if aim_slope > 0.35 {
        return Err(FitError::Mismatch(format!(
            "the fit tilted the sight line {:.0}° from the tracker's axis, so check the tracker mount",
            aim_slope.atan().to_degrees()
        )));
    }
    if marker_mm > 150.0 * size_m[0] {
        return Err(FitError::Mismatch(format!(
            "a marker sits {marker_mm:.0} mm from where the screen shows it, so check the marker positions and the screen size"
        )));
    }
    let mut squared = 0.0;
    let mut check_rms = 0.0_f64;
    for sample in checks {
        let mut view = initial_view(
            &geometry.markers,
            sample,
            Point2::from(center(&geometry.markers)),
        )?;
        check_rms = check_rms.max(refine(&mut geometry, std::slice::from_mut(&mut view))?);
        squared += (view.hit - meters(sample.target)).norm_squared();
    }
    let validation_mm = 1000.0 * (squared / 3.0).sqrt();
    if !validation_mm.is_finite() || validation_mm > CHECK_MM_LIMIT * scale {
        return Err(FitError::Validation(validation_mm));
    }
    let layout =
        crate::placement::tracker_order(&geometry.markers).map_err(|_error| FitError::Layout)?;
    let screen = ScreenCalibration {
        marker_power: odyssey_common::MarkerPower::default(),
        rotation: UnitQuaternion::identity(),
        homography: Matrix3::from_diagonal(&Vector3::new(
            size_m[0].recip(),
            size_m[1].recip(),
            1.0,
        ))
        .cast(),
        object_points: layout
            .order
            .map(|i| Point3::from(geometry.markers[i].coords.push(0.0).cast())),
        surface: None,
    };
    screen.validate().map_err(|_error| FitError::Inconsistent)?;
    let rotation = UnitQuaternion::rotation_between(&Vector3::z(), &geometry.direction)
        .ok_or(FitError::Inconsistent)?;
    let sight_shift_mm =
        sight.map(|[x, y]| 1000.0 * (geometry.origin.xy() - Vector2::new(x, y)).norm());
    Ok(Fit {
        screen,
        zero: Isometry3::from_parts(Translation3::from(geometry.origin), rotation).cast(),
        validation_mm,
        quality: grade(pose_rms.max(check_rms), &POSE, 1.0).min(grade(
            validation_mm,
            &CHECK_MM,
            scale,
        )),
        sight_shift_mm,
    })
}

/// Aims in a sight calibration: near and far level, midway tilted each way, and one independent
/// midway level check.
pub const SIGHT_AIMS: usize = 5;

// Least-squares line: centroid, unit direction with z >= 0, and RMS distance of the points.
fn fit_line(points: &[Vector3<f64>]) -> (Vector3<f64>, Vector3<f64>, f64) {
    let n = points.len() as f64;
    let centroid = points.iter().sum::<Vector3<f64>>() / n;
    let mut scatter = Matrix3::zeros();
    for p in points {
        let d = p - centroid;
        scatter += d * d.transpose();
    }
    let eigen = scatter.symmetric_eigen();
    let major = eigen.eigenvalues.imax();
    let direction = eigen.eigenvectors.column(major).into_owned();
    let direction = if direction.z < 0.0 {
        -direction
    } else {
        direction
    };
    let off_line = (scatter.trace() - eigen.eigenvalues[major]).max(0.0);
    (centroid, direction, (off_line / n).sqrt())
}

/// Estimates the sight line from five aims at a screen whose geometry is already known.
///
/// `samples` are in order: near level, far level, midway tilted one way, midway tilted the
/// other way, and a midway level check that never touches the fit. The screen is flat, in
/// physical screen space, and returned unchanged. Each aim gives the camera pose by single-view
/// refinement against the known markers. The aimed display points, seen from those poses, lie
/// on the sight line in the camera frame.
///
/// # Errors
///
/// Returns an error for a screen that is not flat, insufficient motion, aims that do not share
/// one sight line, and a check aim that misses.
pub fn solve_sight(screen: &ScreenCalibration<f32>, samples: &[Sample]) -> Result<Fit, FitError> {
    if screen.surface.is_some()
        || screen.validate().is_err()
        || screen.object_points.iter().any(|p| p.z.abs() > 1e-3)
    {
        return Err(FitError::Input);
    }
    let Some(to_meters) = screen.homography.cast::<f64>().try_inverse() else {
        return Err(FitError::Input);
    };
    let meters = |uv: Point2<f64>| to_meters.transform_point(&uv);
    let Some((check, training)) = samples.split_last() else {
        return Err(FitError::Input);
    };
    if samples.len() != SIGHT_AIMS
        || samples
            .iter()
            .any(|s| !s.target.iter().all(|x| (0.0..=1.0).contains(x)))
    {
        return Err(FitError::Input);
    }
    let mut geometry = Geometry {
        markers: screen
            .object_points
            .map(|p| Point2::new(f64::from(p.x), f64::from(p.y))),
        origin: Vector3::zeros(),
        direction: Vector3::z(),
        sight: None,
        anchors: None,
    };
    let start = Point2::from(center(&geometry.markers));
    let mut views = training
        .iter()
        .map(|s| initial_view(&geometry.markers, s, start))
        .collect::<Result<Vec<_>, _>>()?;
    if !moves_enough(&views) {
        return Err(FitError::Motion);
    }
    // The default sight is the optical axis through the origin, so the single-view solve
    // is a plain camera pose. The aimed point then follows from the pose.
    let mut points = Vec::with_capacity(views.len());
    let mut pose_rms = 0.0_f64;
    for (view, sample) in views.iter_mut().zip(training) {
        pose_rms = pose_rms.max(refine(&mut geometry, std::slice::from_mut(view))?);
        let aimed = view.screen_to_camera * (meters(sample.target) - view.hit).push(0.0);
        points.push(aimed + Vector3::z() * view.depth);
    }
    let (centroid, axis, rms) = fit_line(&points);
    if rms > SIGHT_LINE_RMS_M || axis.z < 0.5 {
        return Err(FitError::Mismatch(
            "the aims do not share one sight line, so hold steadier and vary the distance".into(),
        ));
    }
    geometry.direction = axis / axis.z;
    geometry.origin = centroid - geometry.direction * centroid.z;
    if geometry.origin.norm() > 0.35 || geometry.direction.xy().norm() > 0.35 {
        return Err(FitError::Mismatch(
            "the sight line is far from the tracker's axis".into(),
        ));
    }
    let mut view = initial_view(&geometry.markers, check, start)?;
    pose_rms = pose_rms.max(refine(&mut geometry, std::slice::from_mut(&mut view))?);
    let validation_mm = 1000.0 * (view.hit - meters(check.target)).norm();
    if !validation_mm.is_finite() || validation_mm > CHECK_MM_LIMIT {
        return Err(FitError::Validation(validation_mm));
    }
    let rotation = UnitQuaternion::rotation_between(&Vector3::z(), &geometry.direction)
        .ok_or(FitError::Inconsistent)?;
    Ok(Fit {
        screen: screen.clone(),
        zero: Isometry3::from_parts(Translation3::from(geometry.origin), rotation).cast(),
        validation_mm,
        quality: grade(pose_rms, &POSE, 1.0)
            .min(grade(rms, &LINE_M, 1.0))
            .min(grade(validation_mm, &CHECK_MM, 1.0)),
        sight_shift_mm: None,
    })
}

/// Width and height in meters of the lit area a saved screen calibration describes.
#[must_use]
pub fn screen_size_m(screen: &ScreenCalibration<f32>) -> Option<[f64; 2]> {
    let to_meters = screen.homography.cast::<f64>().try_inverse()?;
    let origin = to_meters.transform_point(&Point2::origin());
    let far = to_meters.transform_point(&Point2::new(1.0, 1.0));
    let size = [(far.x - origin.x).abs(), (far.y - origin.y).abs()];
    size.iter()
        .all(|d| (0.01..=100.0).contains(d))
        .then_some(size)
}
