use odyssey_autocalib::manual::{
    Fit, FitError, Quality, SIGHT_AIMS, Sample, TARGETS, TICKS, screen_size_m, solve, solve_sight,
};
use odyssey_sim::dataset::{ScenePose, project_world};

use super::*;

const SIZE: [f64; 2] = [1.2, 0.675];
const CAMERA: [[f64; 3]; 3] = [
    [12645.0, 0.0, 10240.0],
    [0.0, 12645.0, 7680.0],
    [0.0, 0.0, 1.0],
];

fn sight() -> Isometry3<f64> {
    Isometry3::from_parts(
        Translation3::new(0.019, -0.081, 0.0),
        UnitQuaternion::from_scaled_axis(Vector3::new(0.018, 0.012, 0.0)),
    )
}

fn display() -> odyssey_common::ScreenCalibration<f32> {
    let mut screen = odyssey_sim::synthetic_screen_calibration();
    for (point, [x, y]) in screen.object_points.iter_mut().zip([
        [-12., 9.],
        [15., -8.],
        [-17., -10.],
        [5., -7.],
        [9., 13.],
        [-3., 16.],
    ]) {
        *point += Vector3::new(x, y, 0.0) * 0.001;
    }
    screen
}

fn camera_tracker() -> DeviceTracker {
    let mut tracker = DeviceTracker::new(None);
    tracker.set_cameras(CameraModels {
        near_field: RosOpenCvIntrinsics::from_params(12645.0, 0.0, 12645.0, 10240.0, 7680.0),
        ..CameraModels::placeholder()
    });
    tracker
}

/// Aims `sight` at `uv` from `depth` meters and returns the camera's unordered rays.
fn capture(
    tracker: &mut DeviceTracker,
    sight: &Isometry3<f64>,
    [u, v]: [f64; 2],
    depth: f64,
    rotation: UnitQuaternion<f64>,
) -> Sample {
    let markers = display().object_points;
    capture_with_markers(tracker, sight, [u, v], depth, rotation, &markers)
}

fn capture_with_markers(
    tracker: &mut DeviceTracker,
    sight: &Isometry3<f64>,
    [u, v]: [f64; 2],
    depth: f64,
    rotation: UnitQuaternion<f64>,
    markers: &[Point3<f32>; 6],
) -> Sample {
    let target = Vector3::new(u * SIZE[0], v * SIZE[1], 0.0);
    let position = target - rotation * (sight * Point3::new(0., 0., depth)).coords;
    let pose = ScenePose {
        position_m: position.into(),
        orientation_xyzw: rotation.coords.into(),
    };
    let report = [3, 5, 1, 0, 2, 4].map(|index| {
        let world = markers[index].coords.cast::<f64>().into();
        let [x, y] = project_world([20480, 15360], &CAMERA, &[0.; 5], &pose, world)
            .expect("the pose keeps all six markers in view");
        Point2::new(x.round() as f32, y.round() as f32)
    });
    let mut frames = tracker.subscribe_aims();
    tracker.observe_with(
        &report,
        &[],
        MarkersReport::UNITS_PER_PX,
        &ScreenCalibrationList::new(),
    );
    assert!(frames.has_changed().expect("tracker is connected"));
    Sample {
        target: Point2::new(u, v),
        markers: frames
            .borrow_and_update()
            .rays
            .expect("all six markers are visible")
            .map(nalgebra::OPoint::cast),
    }
}

fn observations(roll: bool, vary_depth: bool) -> Vec<Sample> {
    observations_for(&display().object_points, roll, vary_depth)
}

fn observations_for(markers: &[Point3<f32>; 6], roll: bool, vary_depth: bool) -> Vec<Sample> {
    observations_at(markers, roll, |i| if vary_depth { RANGES[i] } else { 2.5 })
}

const RANGES: [f64; 15] = [
    2.0, 2.7, 3.4, 3.4, 2.0, 2.7, 2.0, 3.4, 2.7, 3.4, 2.0, 2.7, 3.4, 2.0, 2.7,
];

fn observations_at(
    markers: &[Point3<f32>; 6],
    roll: bool,
    depth_of: impl Fn(usize) -> f64,
) -> Vec<Sample> {
    let mut tracker = camera_tracker();
    let mut samples = Vec::new();
    let cants = [
        -1., 1., 0., 1., -1., 1., 0., -1., 0., -1., 1., -1., 1., -1., 0.,
    ];
    for (i, uv) in TARGETS.into_iter().enumerate() {
        let depth = depth_of(i);
        let cant = if roll {
            cants[i] * 25_f64.to_radians()
        } else {
            0.0
        };
        let rotation = UnitQuaternion::from_euler_angles(
            [0.12, -0.03, -0.16][i % 3],
            [-0.16, 0.03, 0.15][(i / 3) % 3],
            cant,
        );
        samples.push(capture_with_markers(
            &mut tracker,
            &sight(),
            uv,
            depth,
            rotation,
            markers,
        ));
    }
    assert!(!tracker.foveated.init());
    samples
}

/// Near level, far level, midway tilted 25° each way, midway level check, all at the center.
const SIGHT_DEPTHS: [f64; SIGHT_AIMS] = [2.0, 3.4, 2.7, 2.7, 2.7];
const SIGHT_CANTS_DEG: [f64; SIGHT_AIMS] = [0.0, 0.0, -25.0, 25.0, 0.0];

fn sight_observations(
    truth: &Isometry3<f64>,
    depths: [f64; SIGHT_AIMS],
    cants_deg: [f64; SIGHT_AIMS],
) -> Vec<Sample> {
    let mut tracker = camera_tracker();
    let samples = (0..SIGHT_AIMS)
        .map(|i| {
            let rotation = UnitQuaternion::from_euler_angles(
                [0.10, -0.04, 0.08, -0.12, 0.02][i],
                [-0.14, 0.10, 0.05, -0.08, 0.12][i],
                cants_deg[i].to_radians(),
            );
            capture(&mut tracker, truth, [0.5, 0.5], depths[i], rotation)
        })
        .collect();
    assert!(!tracker.foveated.init());
    samples
}

fn assert_sight_matches(fit: &Fit, truth: &Isometry3<f64>, tolerance_m: f64) {
    let recovered = fit.zero.cast::<f64>();
    for depth in [1.8, 3.8] {
        let at = Point3::new(0., 0., depth);
        let miss = (recovered * at - truth * at).norm();
        assert!(miss < tolerance_m, "{miss} m at {depth} m");
    }
    for axis in 0..2 {
        let truth_direction = truth.rotation * Vector3::z();
        let direction = recovered.rotation * Vector3::z();
        assert_eq!(
            direction[axis].signum(),
            truth_direction[axis].signum(),
            "direction axis {axis}"
        );
        assert_eq!(
            recovered.translation.vector[axis].signum(),
            truth.translation.vector[axis].signum(),
            "origin axis {axis}"
        );
    }
}

#[test]
fn manual_calibration_recovers_sight_and_screen_before_tracking() {
    let samples = observations(true, true);
    let fit = solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples).unwrap();
    let expected = sight().cast::<f32>();
    let origin_error = (fit.zero.translation.vector - expected.translation.vector).norm();
    let angle = fit.zero.rotation.angle_to(&expected.rotation);
    assert!(origin_error < 0.002);
    assert!(angle < 0.001);
    assert!(fit.validation_mm < 1.0);
    let size = screen_size_m(&fit.screen).unwrap();
    assert!((size[0] - SIZE[0]).abs() < 1e-4 && (size[1] - SIZE[1]).abs() < 1e-4);
    for marker in display().object_points {
        assert!(
            fit.screen
                .object_points
                .iter()
                .any(|p| (marker - p).norm() < 0.002)
        );
    }
}

#[test]
fn a_guessed_size_is_corrected_by_the_saved_sight_offset() {
    let samples = observations(true, true);
    for ratio in [0.5, 0.8, 1.1, 2.0, 4.0] {
        let guess = [SIZE[0] * ratio, SIZE[1] * ratio];
        let fit = solve(guess, TICKS.map(Point2::from), None, 0.0, &samples)
            .unwrap_or_else(|e| panic!("ratio {ratio}: {e}"));
        let saved = sight().translation.vector.xy().norm();
        let fitted = f64::from(fit.zero.translation.vector.xy().norm());
        let fit = fit.rescaled((saved / fitted) as f32);
        let size = screen_size_m(&fit.screen).unwrap();
        assert!((size[0] - SIZE[0]).abs() < 0.01, "ratio {ratio}: {size:?}");
        let expected = sight().cast::<f32>();
        let miss = (fit.zero.translation.vector - expected.translation.vector).norm();
        assert!(miss < 0.002, "ratio {ratio}: {miss}");
    }
}

#[test]
fn manual_fit_uses_supplied_top_and_sides_ticks_with_emitter_offsets() {
    let ticks = [
        [0.2, 0.0],
        [0.5, 0.0],
        [0.8, 0.0],
        [0.0, 0.5],
        [1.0, 0.28],
        [1.0, 0.72],
    ];
    let offsets = [
        [6., -14.],
        [7., -22.],
        [-6., -27.],
        [-34., 7.],
        [14., 6.],
        [22., -7.],
    ];
    let markers = std::array::from_fn(|i| {
        Point3::new(
            (ticks[i][0] * SIZE[0] + offsets[i][0] * 0.001) as f32,
            (ticks[i][1] * SIZE[1] + offsets[i][1] * 0.001) as f32,
            0.0,
        )
    });
    let samples = observations_for(&markers, true, true);
    let fit = solve(SIZE, ticks.map(Point2::from), None, 0.0, &samples).unwrap();
    let expected = sight().cast::<f32>();
    assert!((fit.zero.translation.vector - expected.translation.vector).norm() < 0.002);
    assert!(fit.zero.rotation.angle_to(&expected.rotation) < 0.001);
    for marker in markers {
        assert!(
            fit.screen
                .object_points
                .iter()
                .any(|point| (marker - point).norm() < 0.002)
        );
    }
}

#[test]
fn sight_fit_recovers_offset_signs_on_a_known_screen() {
    for (sx, sy) in [(1., 1.), (-1., 1.), (1., -1.), (-1., -1.)] {
        let truth = Isometry3::from_parts(
            Translation3::new(0.03 * sx, 0.05 * sy, 0.0),
            UnitQuaternion::from_scaled_axis(Vector3::new(0.02 * sy, 0.015 * sx, 0.0)),
        );
        let samples = sight_observations(&truth, SIGHT_DEPTHS, SIGHT_CANTS_DEG);
        let fit = solve_sight(&display(), &samples).unwrap();
        assert_sight_matches(&fit, &truth, 0.005);
        assert!(fit.validation_mm < 2.0, "{}", fit.validation_mm);
        assert_eq!(fit.screen, display());
    }
}

#[test]
fn sight_fit_check_error_tracks_small_aim_and_marker_noise() {
    let mut samples = sight_observations(&sight(), SIGHT_DEPTHS, SIGHT_CANTS_DEG);
    for (i, sample) in samples.iter_mut().enumerate() {
        let phase = 1.73 * i as f64;
        sample.target += Vector2::new(0.002 * phase.sin(), 0.003 * phase.cos());
        for (j, ray) in sample.markers.iter_mut().enumerate() {
            let phase = phase + 2.2 * j as f64;
            *ray += Vector2::new(phase.cos(), phase.sin()) * 0.0003;
        }
    }
    let fit = solve_sight(&display(), &samples).unwrap();
    assert!(
        (0.2..10.0).contains(&fit.validation_mm),
        "{}",
        fit.validation_mm
    );
    assert_sight_matches(&fit, &sight(), 0.02);
}

#[test]
fn sight_fit_works_with_a_modest_change_in_distance() {
    let depths = [2.5, 2.9, 2.7, 2.7, 2.7];
    let samples = sight_observations(&sight(), depths, SIGHT_CANTS_DEG);
    let fit = solve_sight(&display(), &samples).expect("a 1.16 ratio is enough");
    assert_sight_matches(&fit, &sight(), 0.03);
}

#[test]
fn sight_fit_rejects_missing_motion_and_inconsistent_aims() {
    let screen = display();
    let no_tilt = sight_observations(&sight(), SIGHT_DEPTHS, [0.0; SIGHT_AIMS]);
    assert_eq!(solve_sight(&screen, &no_tilt), Err(FitError::Motion));

    let samples = sight_observations(&sight(), SIGHT_DEPTHS, SIGHT_CANTS_DEG);
    let mut missed = samples.clone();
    missed[4].target.x += 0.1;
    let loose = solve_sight(&screen, &missed).expect("a miss of about 120 mm is still saved");
    assert_eq!(loose.quality, Quality::VeryPoor);
    missed[4].target.x += 0.35;
    assert!(matches!(
        solve_sight(&screen, &missed),
        Err(FitError::Validation(_))
    ));
    let mut off_line = samples.clone();
    off_line[2].target.x += 0.3;
    let scattered = solve_sight(&screen, &off_line);
    assert!(
        matches!(&scattered, Ok(fit) if fit.quality == Quality::VeryPoor)
            || matches!(scattered, Err(FitError::Mismatch(_))),
        "{scattered:?}"
    );

    assert_eq!(
        solve_sight(&screen, &samples[..SIGHT_AIMS - 1]),
        Err(FitError::Input)
    );
    let mut outside = samples;
    outside[0].target.x = 1.5;
    assert_eq!(solve_sight(&screen, &outside), Err(FitError::Input));
}

#[test]
fn manual_check_error_tracks_small_aim_and_marker_noise() {
    let mut samples = observations(true, true);
    for (i, sample) in samples.iter_mut().enumerate() {
        let phase = 1.73 * i as f64;
        sample.target += Vector2::new(0.002 * phase.sin(), 0.003 * phase.cos());
        for (j, ray) in sample.markers.iter_mut().enumerate() {
            let phase = phase + 2.2 * j as f64;
            *ray += Vector2::new(phase.cos(), phase.sin()) * 0.0003;
        }
    }
    let fit = solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples).unwrap();
    assert!(
        (0.5..8.0).contains(&fit.validation_mm),
        "{}",
        fit.validation_mm
    );
    let recovered = fit.zero.cast::<f64>();
    for depth in [1.8, 3.8] {
        let at = Point3::new(0., 0., depth);
        assert!((recovered * at - sight() * at).norm() < 0.01);
    }
}

#[test]
fn manual_calibration_fits_with_slightly_different_distances() {
    // Distances within 2.4 m to 2.6 m, a ratio of 1.08, as in a small room.
    let samples = observations_at(&display().object_points, true, |i| {
        2.4 + 0.05 * (i % 5) as f64
    });
    let fit = solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples);
    assert_eq!(fit.expect("fits").quality, Quality::Good);
}

#[test]
fn manual_calibration_rejects_unobservable_sight_and_missed_checks() {
    for samples in [observations(false, true), observations(true, false)] {
        let result = solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples);
        assert!(
            matches!(
                result,
                Err(FitError::Motion | FitError::Inconsistent | FitError::Mismatch(_))
            ),
            "{result:?}"
        );
    }
    let mut samples = observations(true, true);
    samples[14].target.x += 0.1;
    let loose =
        solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples).expect("a loose fit is saved");
    assert!(loose.quality <= Quality::Poor, "{:?}", loose.quality);
    samples[14].target.x += 0.35;
    assert!(matches!(
        solve(SIZE, TICKS.map(Point2::from), None, 0.0, &samples),
        Err(FitError::Validation(_))
    ));
}

#[test]
fn manual_zero_from_client_pose_rotates_the_sight_origin_with_the_tracker() {
    let mut screens = ScreenCalibrationList::new();
    screens.push((0, display()));
    let mut tracker = DeviceTracker::new(None);
    let target = Point2::new(0.7, 0.4);
    let zero = sight().cast::<f32>();
    for roll in [-0.55, 0.0, 0.55] {
        let orientation = UnitQuaternion::from_euler_angles(0.15, -0.1, roll);
        let position = screens[0].1.point_at_uv(target).unwrap()
            - orientation * (zero * Point3::new(0., 0., 2.5)).coords;
        tracker.foveated.filter.orientation = orientation;
        tracker.foveated.filter.position = position;
        let (rotation, translation, aim) =
            ats_helpers::get_raycast_aimpoint(&tracker.foveated, &screens[0].1, Some(zero));
        assert!((aim.unwrap().0 - target).norm() < 1e-5);
        let event = TrackingEvent {
            timestamp: 0,
            screen_id: 0,
            pose: transform_pose_for_client(*rotation.matrix(), translation.vector),
            distance: 2.5,
            aimpoint: target.coords,
        };
        let fitted =
            calculate_zero_offset_from_tracking_event(zero.translation, target, &screens, &event)
                .unwrap();
        assert!(fitted.angle_to(&zero.rotation) < 1e-5);
    }
}

#[test]
fn the_marker_view_reports_every_spot_as_a_fraction_of_the_image() {
    let mut tracker = camera_tracker();
    let frames = tracker.subscribe_aims();
    // Three spots: not a full pattern, so no rays, but all three are visible.
    let report = [
        Point2::new(0.0, 0.0),
        Point2::new(10240.0, 7680.0),
        Point2::new(20480.0, 15360.0),
    ];
    tracker.observe_with(
        &report,
        &[],
        MarkersReport::UNITS_PER_PX,
        &ScreenCalibrationList::new(),
    );
    let view = frames.borrow().clone();
    assert!(view.rays.is_none());
    let spots: Vec<_> = view.visible.iter().map(|p| (p.x, p.y)).collect();
    assert_eq!(spots, [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)]);
}

#[test]
fn an_entered_sight_offset_makes_a_single_distance_fit() {
    let samples = observations(true, false);
    let fit = solve(
        SIZE,
        TICKS.map(Point2::from),
        Some([0.0, -0.0635]),
        0.0,
        &samples,
    )
    .expect("the prior fixes what one distance cannot");
    let origin = fit.zero.translation.vector.cast::<f64>();
    assert!((origin - sight().translation.vector).xy().norm() < 0.03);
}

#[test]
fn varied_distances_move_an_entered_sight_offset_toward_the_truth() {
    let samples = observations(true, true);
    let entered = [0.0, -0.0635];
    let fit = solve(SIZE, TICKS.map(Point2::from), Some(entered), 0.0, &samples)
        .expect("the entered offset is a few centimeters off");
    let truth = sight().translation.vector;
    let origin = fit.zero.translation.vector.cast::<f64>();
    let prior_error = (Vector3::new(entered[0], entered[1], 0.0) - truth)
        .xy()
        .norm();
    assert!((origin - truth).xy().norm() < prior_error / 2.0);
    assert!(fit.sight_shift_mm.is_some_and(|mm| mm > 10.0));
}
