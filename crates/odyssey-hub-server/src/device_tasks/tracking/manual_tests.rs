use odyssey_autocalib::manual::{FitError, Quality, Sample, TARGETS, TICKS, screen_size_m, solve};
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
        0,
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
    assert!(!tracker.timeline.now().init());
    samples
}

fn anchors(size: [f64; 2]) -> [Point2<f64>; 6] {
    TICKS.map(|[u, v]| Point2::new(u * size[0], v * size[1]))
}

#[test]
fn manual_calibration_recovers_sight_and_screen_before_tracking() {
    let samples = observations(true, true);
    let fit = solve(SIZE, anchors(SIZE), None, &samples).unwrap();
    let expected = sight().cast::<f32>();
    let origin_error = (fit.zero.translation.vector - expected.translation.vector).norm();
    let angle = fit.zero.rotation.angle_to(&expected.rotation);
    assert!(origin_error < 0.002);
    assert!(angle < 0.001);
    assert!(fit.validation_mm < 1.0);
    assert!(fit.screen_mm < 2.0, "{} mm", fit.screen_mm);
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
        let fit = solve(guess, anchors(guess), None, &samples)
            .unwrap_or_else(|e| panic!("ratio {ratio}: {e}"));
        let origin = sight().translation.vector.xy();
        let scale = origin.norm() / f64::from(fit.zero.translation.vector.xy().norm());
        let fit = solve(
            guess.map(|d| d * scale),
            anchors(guess.map(|d| d * scale)),
            Some(origin.into()),
            &samples,
        )
        .unwrap();
        let size = screen_size_m(&fit.screen).unwrap();
        assert!((size[0] - SIZE[0]).abs() < 0.01, "ratio {ratio}: {size:?}");
        assert_eq!(fit.zero.translation, sight().cast::<f32>().translation);
        assert!(fit.validation_mm < 1.0, "ratio {ratio}: {fit:?}");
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
    let layout = ticks.map(|[u, v]| Point2::new(u * SIZE[0], v * SIZE[1]));
    let fit = solve(SIZE, layout, None, &samples).unwrap();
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
    let fit = solve(SIZE, anchors(SIZE), None, &samples).unwrap();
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
    let fit = solve(SIZE, anchors(SIZE), None, &samples);
    assert_eq!(fit.expect("fits").quality, Quality::Good);
}

#[test]
fn manual_calibration_rejects_unobservable_sight_and_missed_checks() {
    for samples in [observations(false, true), observations(true, false)] {
        let result = solve(SIZE, anchors(SIZE), None, &samples);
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
    let loose = solve(SIZE, anchors(SIZE), None, &samples).unwrap();
    assert_eq!(loose.quality, Quality::VeryPoor);
    assert!(loose.screen_mm < 1.0);
    assert!((loose.validation_mm - 120.0 / 3.0_f64.sqrt()).abs() < 1.0);
    samples[14].target.x += 0.35;
    assert!(matches!(
        solve(SIZE, anchors(SIZE), None, &samples),
        Err(FitError::Validation(_))
    ));
}

#[test]
fn final_manual_fit_is_unusable_above_100_mm_of_aim_error() {
    for (miss_mm, expected) in [
        (99.0, Quality::VeryPoor),
        (101.0, Quality::Unusable),
        (300.0, Quality::Unusable),
    ] {
        let mut samples = observations(true, true);
        samples[14].target.x += miss_mm * 3.0_f64.sqrt() / (1000.0 * SIZE[0]);
        let fit = solve(
            SIZE,
            anchors(SIZE),
            Some(sight().translation.vector.xy().into()),
            &samples,
        )
        .unwrap();
        assert_eq!(fit.quality, expected, "aim check: {} mm", fit.validation_mm);
    }
}

#[test]
fn manual_zero_from_client_pose_rotates_the_sight_origin_with_the_tracker() {
    let mut screens = ScreenCalibrationList::new();
    screens.push((0, display()));
    let mut filter = FoveatedAimpointState::new();
    let target = Point2::new(0.7, 0.4);
    let zero = sight().cast::<f32>();
    for roll in [-0.55, 0.0, 0.55] {
        let orientation = UnitQuaternion::from_euler_angles(0.15, -0.1, roll);
        let position = screens[0].1.point_at_uv(target).unwrap()
            - orientation * (zero * Point3::new(0., 0., 2.5)).coords;
        filter.filter.orientation = orientation;
        filter.filter.position = position;
        let (rotation, translation, aim) =
            ats_helpers::get_raycast_aimpoint(&filter, &screens[0].1, Some(zero));
        assert!((aim.unwrap().0 - target).norm() < 1e-5);
        let pose = transform_pose_for_client(*rotation.matrix(), translation.vector);
        let aim_pose = sight_pose(*rotation.matrix(), translation.vector, Some(zero));
        let on_screen = client_axis_flip() * screens[0].1.point_at_uv(target).unwrap().coords;
        let line = (on_screen - aim_pose.translation).normalize();
        assert!(
            (line + aim_pose.rotation.column(2)).norm() < 1e-5,
            "the sight line misses the aimpoint at roll {roll}"
        );
        let start = client_axis_flip() * zero.translation.vector;
        assert!((aim_pose.translation - pose.translation - pose.rotation * start).norm() < 1e-5);
        let bare = sight_pose(*rotation.matrix(), translation.vector, None);
        assert_eq!(
            (bare.rotation, bare.translation),
            (pose.rotation, pose.translation)
        );
        let event = TrackingEvent {
            timestamp: 0,
            screen_id: 0,
            pose,
            aim_pose,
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
        0,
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
        anchors(SIZE),
        Some(sight().translation.vector.xy().into()),
        &samples,
    )
    .expect("the measured offset fixes what one distance cannot");
    assert!(fit.screen_mm < 1.0 && fit.validation_mm < 1.0, "{fit:?}");
}

#[test]
fn an_entered_sight_offset_is_fixed_even_when_a_few_centimeters_off() {
    let samples = observations(true, true);
    let entered = [0.0, -0.0635];
    let fit = solve(SIZE, anchors(SIZE), Some(entered), &samples)
        .expect("a few centimeters of error in the entered offset still fits");
    assert_eq!(fit.zero.translation, Translation3::new(0.0, -0.0635, 0.0));
    assert!(
        fit.screen_mm > 1.0,
        "a wrong offset should affect the fit: {fit:?}"
    );
}

#[test]
fn markers_snapped_to_an_edge_are_never_fitted_inside_it() {
    let mut inside = display().object_points;
    for point in &mut inside {
        point.y += if point.y < 0.1 { 0.08 } else { 0.0 };
    }
    let samples = observations_for(&inside, true, true);
    let fit = solve(
        SIZE,
        anchors(SIZE),
        Some(sight().translation.vector.xy().into()),
        &samples,
    )
    .unwrap();
    let outside = fit
        .screen
        .object_points
        .iter()
        .filter(|p| p.y <= 1e-6)
        .count();
    assert_eq!(outside, 3, "top markers fitted inside the screen: {fit:?}");
}
