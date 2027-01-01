//! Drives a whole calibration against the synthetic camera and compares the
//! result with the scene's ground truth.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml exempts only `#[test]` bodies, not this file's helpers; a failed unwrap is the failure report"
)]

use nalgebra::{
    Matrix3, Point2, Point3, Rotation3, Similarity3, Translation3, UnitQuaternion, Vector3,
};
use odyssey_autocalib::camera::{CameraBackend as _, CaptureSettings};
use odyssey_autocalib::markers::MarkerError;
use odyssey_autocalib::pattern::Picture;
use odyssey_autocalib::session::{
    Calibration, EdgeCheck, Hint, KnownSize, MARKER_FRAMES, MarkerHint, Session, SessionError,
    SessionOptions, SizeSource, SpotsError, Step,
};
use odyssey_autocalib::solve::SolveError;
use odyssey_autocalib::synthetic::{Projection, SyntheticBackend, SyntheticScene, Truth, Wave};
use odyssey_common::{ScreenCalibration, ScreenCorners};

fn open(scene: &SyntheticScene, settings: &CaptureSettings, options: SessionOptions) -> Session {
    let backend = SyntheticBackend::new(scene.clone());
    let camera = backend.list().unwrap().remove(0);
    let stream = backend.open(&camera, settings).unwrap();
    Session::start(stream, scene.aspect(), options)
}

fn calibrate(
    scene: &SyntheticScene,
    options: SessionOptions,
) -> (Calibration, Truth, Matrix3<f64>) {
    let mut session = open(scene, &CaptureSettings::default(), options);
    let preview = session.preview().unwrap();
    assert_eq!(
        preview.hint,
        Hint::Ready,
        "preview: {} of {} dots",
        preview.dots_matched,
        preview.dots_expected
    );

    let mut steps = Vec::new();
    session.measure_screen(&mut |s| steps.push(s)).unwrap();
    assert!(matches!(
        steps.first(),
        Some(Step::Capturing { frame: 0, .. })
    ));
    assert_eq!(steps.last(), Some(&Step::Done));

    let marker_preview = session.preview_markers().unwrap();
    assert_eq!(
        marker_preview.hint,
        MarkerHint::Ready,
        "{:?}",
        marker_preview.blobs
    );
    assert!(marker_preview.matched.is_some());
    session.measure_markers(&mut |_| {}).unwrap();

    let alignment = if scene.imu_enabled {
        scene.camera_to_aligned()
    } else {
        Matrix3::identity()
    };
    (session.finish().unwrap(), scene.truth(), alignment)
}

/// Compares everything the hub consumes with the ground truth.
fn assert_matches_truth(cal: &Calibration, truth: &Truth, alignment: &Matrix3<f64>, tol_m: f64) {
    let expected = truth.calibration(alignment);
    let got = &cal.calibration;

    let [top_left, top_right, bottom_right, bottom_left] = truth.corners_m();
    let truth_corners = ScreenCorners {
        top_left,
        top_right,
        bottom_left,
        bottom_right,
    };
    let corners = got.bounds().unwrap().points();
    for (g, t) in corners.iter().zip(truth_corners.points()) {
        let (gx, gy) = (f64::from(g.x), f64::from(g.y));
        let err = ((gx - t.x).powi(2) + (gy - t.y).powi(2)).sqrt();
        assert!(err < tol_m, "corner {g:?} vs {t:?}: {err} m");
    }

    let size = cal.review.size_m;
    for (got, want) in size.iter().zip(truth.size_m) {
        assert!(
            (got / want - 1.0).abs() < 0.005,
            "size {size:?} vs {:?}",
            truth.size_m
        );
    }
    assert!((cal.review.diagonal_in / truth.diagonal_in() - 1.0).abs() < 0.005);

    for (i, (g, e)) in got
        .object_points
        .iter()
        .zip(&expected.object_points)
        .enumerate()
    {
        let err = f64::from((g - e).norm());
        assert!(err < tol_m, "marker {i}: {g:?} vs {e:?} ({err} m)");
    }

    let angle = got.rotation.angle_to(&expected.rotation).to_degrees();
    assert!(angle < 0.5, "rotation off by {angle} degrees");

    // The homography maps meters to the unit square and the corners back.
    let inverse = got.homography.try_inverse().unwrap();
    let br = inverse.transform_point(&Point2::new(1.0, 1.0));
    assert!((f64::from(br.x) - truth.size_m[0]).abs() < tol_m);
}

#[test]
fn default_scene_is_recovered() {
    let scene = SyntheticScene::default();
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
    assert!(
        cal.review.plane_rmse_m < 0.004,
        "plane rmse {}",
        cal.review.plane_rmse_m
    );
    assert_eq!(cal.review.dots_used, cal.review.dots_expected);
    assert!(cal.review.gravity_aligned);
    // The review's danger circle describes the averaged marker positions, not
    // the noisier first frame of the marker burst.
    let circle = cal.review.seed_circle.unwrap();
    for marker in &cal.calibration.object_points[..3] {
        let point = Point2::new(f64::from(marker.x), f64::from(marker.y));
        assert!(((point - circle.center).norm() - circle.radius).abs() < 1e-6);
    }
    // Markers project into the color image inside the screen outline.
    for p in cal.review.marker_px {
        assert!(p.x > 0.0 && p.x < 1280.0 && p.y > 0.0 && p.y < 720.0);
    }
}

#[test]
fn noisy_depth_with_holes_and_outliers() {
    let scene = SyntheticScene {
        depth_noise_m: 0.004,
        depth_hole_fraction: 0.12,
        depth_outlier_fraction: 0.05,
        depth_dropout_region: Some([0.55, 0.3, 0.8, 0.6]),
        color_noise: 4.0,
        ..SyntheticScene::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

#[test]
fn rotated_and_offset_camera() {
    let scene = SyntheticScene {
        screen_center_m: Vector3::new(0.45, -0.15, 2.3),
        screen_yaw_deg: -22.0,
        screen_pitch_deg: 4.0,
        camera_yaw_deg: 11.0,
        camera_pitch_deg: 9.0,
        camera_roll_deg: 7.0,
        ..SyntheticScene::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

/// A tracker starts only on a screen that leans as its calibration says, give or take 11 degrees.
#[test]
fn a_camera_that_cannot_tell_which_way_is_down_has_the_screen_straight() {
    let scene = SyntheticScene {
        imu_enabled: false,
        camera_pitch_deg: -15.0,
        camera_roll_deg: 3.0,
        // Above the camera, which looks up at it.
        screen_center_m: Vector3::new(0.0, -0.6, 2.3),
        ..SyntheticScene::default()
    };
    let (cal, truth, _) = calibrate(&scene, SessionOptions::default());
    assert!(!cal.review.gravity_aligned);
    assert_eq!(cal.calibration.rotation, UnitQuaternion::identity());
    let straight = Calibration {
        calibration: ScreenCalibration {
            rotation: truth.calibration(&Matrix3::identity()).rotation,
            ..cal.calibration
        },
        ..cal
    };
    assert_matches_truth(&straight, &truth, &Matrix3::identity(), 0.003);

    let three = calibrate_from(
        &SyntheticScene {
            imu_enabled: false,
            camera_pitch_deg: -15.0,
            screen_center_m: Vector3::new(0.0, -0.75, 2.8),
            ..wavy(0.003)
        },
        &THREE_SPOTS,
    )
    .unwrap();
    assert!(!three.review.gravity_aligned);
    assert_eq!(three.calibration.rotation, UnitQuaternion::identity());
}

#[test]
fn clutter_away_from_the_screen_is_ignored() {
    let scene = SyntheticScene {
        // A lamp up in a corner and a reflection down in another, both well off the screen.
        ir_clutter: vec![Point2::new(100.0, 60.0), Point2::new(40.0, 360.0)],
        ..SyntheticScene::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

#[test]
fn a_seventh_bright_spot_on_the_screen_is_refused_with_its_count() {
    let scene = SyntheticScene {
        // Between the markers, on the screen: it cannot be told from a marker.
        ir_clutter: vec![Point2::new(300.0, 200.0)],
        ..SyntheticScene::default()
    };
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    session.measure_screen(&mut |_| {}).unwrap();
    let preview = session.preview_markers().unwrap();
    assert_eq!(preview.hint, MarkerHint::WrongCount { near_screen: 7 });
    assert!(preview.matched.is_none());
    assert!(matches!(
        session.measure_markers(&mut |_| {}),
        Err(SessionError::Markers(MarkerError::WrongCount {
            near_screen: 7
        }))
    ));
}

#[test]
fn known_diagonal_rectifies_the_size() {
    let mut scene = SyntheticScene::default();
    // The physical screen is 55 inches. The solver gets the user's answer.
    let truth_diagonal = 55.0;
    let options = SessionOptions {
        known_size: Some(KnownSize::Diagonal {
            inches: truth_diagonal,
        }),
        ..SessionOptions::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, options);
    assert!((cal.review.diagonal_in - truth_diagonal).abs() / truth_diagonal < 0.002);
    assert_matches_truth(&cal, &truth, &alignment, 0.003);

    // A wrong answer is honored: the result is scaled to it.
    scene.seed = 2;
    let options = SessionOptions {
        known_size: Some(KnownSize::Diagonal { inches: 60.0 }),
        ..SessionOptions::default()
    };
    let (cal, _, _) = calibrate(&scene, options);
    assert!((cal.review.diagonal_in - 60.0).abs() < 0.05);
}

#[test]
fn known_diagonal_keeps_the_shape_of_very_wide_and_tall_screens() {
    for size in [[1.8, 0.3375], [0.36, 0.84]] {
        let scene = SyntheticScene {
            screen_size_m: size,
            screen_center_m: Vector3::new(0.0, 0.0, 1.6),
            ..SyntheticScene::default()
        };
        let options = SessionOptions {
            known_size: Some(KnownSize::Diagonal {
                inches: scene.truth().diagonal_in(),
            }),
            ..SessionOptions::default()
        };
        let (cal, truth, alignment) = calibrate(&scene, options);
        assert_matches_truth(&cal, &truth, &alignment, 0.003);
    }
}

#[test]
fn preview_explains_what_is_wrong() {
    let default = SyntheticScene::default();
    let settings = CaptureSettings::default();

    let mut blank = open(
        &SyntheticScene {
            show_pattern: false,
            ..default.clone()
        },
        &settings,
        SessionOptions::default(),
    );
    assert_eq!(blank.preview().unwrap().hint, Hint::ScreenNotFound);

    let dark_settings = CaptureSettings {
        color_exposure_us: 25,
        ..CaptureSettings::default()
    };
    let mut dark = open(&default, &dark_settings, SessionOptions::default());
    assert_eq!(dark.preview().unwrap().hint, Hint::TooDark);

    let bright_settings = CaptureSettings {
        color_exposure_us: 120_000,
        ..CaptureSettings::default()
    };
    let mut bright = open(&default, &bright_settings, SessionOptions::default());
    assert_eq!(bright.preview().unwrap().hint, Hint::TooBright);

    // Screen larger than the view: only part of it is visible.
    let wide = SyntheticScene {
        screen_size_m: [3.2, 1.8],
        ..default.clone()
    };
    let mut partial = open(&wide, &settings, SessionOptions::default());
    assert_eq!(partial.preview().unwrap().hint, Hint::ScreenPartlyVisible);

    let mut tilted = open(
        &SyntheticScene {
            camera_pitch_deg: 50.0,
            ..default.clone()
        },
        &settings,
        SessionOptions::default(),
    );
    // Looking down 50 degrees may lose the screen too. Either way the user is told.
    assert_ne!(tilted.preview().unwrap().hint, Hint::Ready);

    let mut depthless = open(
        &SyntheticScene {
            depth_hole_fraction: 0.0,
            depth_dropout_region: Some([0.0, 0.0, 1.0, 1.0]),
            ..default.clone()
        },
        &settings,
        SessionOptions::default(),
    );
    assert_eq!(depthless.preview().unwrap().hint, Hint::DepthPoor);

    let mut near = open(
        &SyntheticScene {
            screen_size_m: [0.6, 0.34],
            screen_center_m: Vector3::new(0.0, 0.0, 0.45),
            ..default.clone()
        },
        &settings,
        SessionOptions::default(),
    );
    assert_eq!(near.preview().unwrap().hint, Hint::TooClose);

    let mut healthy = open(&default, &settings, SessionOptions::default());
    let p = healthy.preview().unwrap();
    assert_eq!(p.hint, Hint::Ready);
    assert!((p.distance_m.unwrap() - 2.0).abs() < 0.3);
    assert!(p.depth_coverage.unwrap() > 0.9);
    assert_eq!(p.dots_matched, p.dots_expected);
}

#[test]
fn measuring_without_a_pattern_fails_cleanly() {
    let mut session = open(
        &SyntheticScene {
            show_pattern: false,
            ..SyntheticScene::default()
        },
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    let err = session.measure_screen(&mut |_| {}).unwrap_err();
    assert!(
        matches!(err, SessionError::Solve(SolveError::PatternNotFound(_))),
        "{err}"
    );
    let attempt = session.attempt_frames();
    assert_eq!(
        attempt.screen_burst.len(),
        SessionOptions::default().burst_frames
    );
    for frame in &attempt.screen_burst {
        assert_eq!(frame.color.width(), session.geometry().color.width);
    }
}

#[test]
fn an_attempt_keeps_every_frame_it_used() {
    let scene = SyntheticScene::default();
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    session.measure_screen(&mut |_| {}).unwrap();
    session.preview_markers().unwrap();
    session.measure_markers(&mut |_| {}).unwrap();
    let attempt = session.attempt_frames();
    assert_eq!(
        attempt.screen_burst.len(),
        SessionOptions::default().burst_frames
    );
    assert_eq!(attempt.marker_burst_ir.len(), MARKER_FRAMES);
    assert!(attempt.marker_preview_ir.is_some());
    // A later failed measurement replaces the screen burst with the failed one.
    let mut blank = open(
        &SyntheticScene {
            show_pattern: false,
            ..scene
        },
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    assert!(blank.attempt_frames().screen_burst.is_empty());
    blank.measure_screen(&mut |_| {}).unwrap_err();
    assert!(!blank.attempt_frames().screen_burst.is_empty());
}

#[test]
fn markers_need_a_measured_screen_and_a_visible_layout() {
    let mut session = open(
        &SyntheticScene::default(),
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    assert!(matches!(
        session.measure_markers(&mut |_| {}),
        Err(SessionError::ScreenNotMeasured)
    ));
    assert!(matches!(
        session.finish(),
        Err(SessionError::ScreenNotMeasured)
    ));
    session.measure_screen(&mut |_| {}).unwrap();
    assert!(matches!(
        session.finish(),
        Err(SessionError::MarkersNotMeasured)
    ));

    session.measure_markers(&mut |_| {}).unwrap();
    session.finish().unwrap();
    // The markers were measured against the first fit.
    session.measure_screen(&mut |_| {}).unwrap();
    assert!(matches!(
        session.finish(),
        Err(SessionError::MarkersNotMeasured)
    ));
}

#[test]
fn infrared_camera_with_its_own_pose_and_lens() {
    use nalgebra::{Rotation3, Vector3};
    use odyssey_autocalib::camera::Extrinsics;

    let mut scene = SyntheticScene::default();
    scene.geometry.ir_to_depth = Extrinsics {
        rotation: Rotation3::from_euler_angles(0.01, -0.02, 0.005).into_inner(),
        translation: Vector3::new(0.045, 0.0, 0.0),
    };
    scene.geometry.ir.fx = 470.0;
    scene.geometry.ir.fy = 470.0;
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

#[test]
fn distant_and_noisy_screen() {
    let scene = SyntheticScene {
        screen_center_m: Vector3::new(0.0, 0.0, 4.0),
        screen_yaw_deg: 25.0,
        depth_noise_m: 0.006,
        ..SyntheticScene::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

fn steep_scene() -> SyntheticScene {
    SyntheticScene {
        screen_yaw_deg: 55.0,
        screen_center_m: Vector3::new(0.35, -0.1, 2.0),
        camera_yaw_deg: 6.0,
        camera_pitch_deg: 4.0,
        ..SyntheticScene::default()
    }
}

#[test]
fn steep_viewing_angle_is_recovered() {
    let (cal, truth, alignment) = calibrate(&steep_scene(), SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
}

/// Large dots at a steep angle have the strongest perspective bias between a
/// dot's centroid and its true center.
#[test]
fn steep_viewing_angle_with_large_dots_is_recovered() {
    use odyssey_autocalib::solve::{SolveOptions, solve_screen};

    let scene = SyntheticScene {
        dot_scale: 1.4,
        ..steep_scene()
    };
    let backend = SyntheticBackend::new(scene.clone());
    let camera = backend.list().unwrap().remove(0);
    let mut stream = backend.open(&camera, &CaptureSettings::default()).unwrap();
    let geometry = *stream.geometry();
    let frames: Vec<_> = (0..9)
        .map(|_| {
            stream
                .next_frames(std::time::Duration::from_secs(1))
                .unwrap()
        })
        .collect();
    let truth = scene.truth();

    let fit = solve_screen(
        &geometry,
        &scene.pattern(),
        &frames,
        &scene.camera_to_aligned(),
        &SolveOptions::default(),
    )
    .expect("solve");
    for (got, want) in fit.corners_m.iter().zip(truth.corners_m()) {
        assert!((got - want).norm() < 0.003, "corner {got:?} vs {want:?}");
    }
    for (got, want) in fit.size_m.iter().zip(truth.size_m) {
        assert!((got / want - 1.0).abs() < 0.005);
    }
}

fn panel_size(scene: &SyntheticScene) -> KnownSize {
    KnownSize::Dimensions {
        width_m: scene.screen_size_m[0],
        height_m: scene.screen_size_m[1],
    }
}

fn size_error(cal: &Calibration, truth: &Truth) -> f64 {
    let [w, h] = cal.review.size_m;
    (w / truth.size_m[0] - 1.0)
        .abs()
        .max((h / truth.size_m[1] - 1.0).abs())
}

#[test]
fn a_known_panel_size_removes_depth_scale_error() {
    let scene = SyntheticScene {
        depth_scale_error: 0.01,
        ..SyntheticScene::default()
    };

    let (unanchored, truth, _) = calibrate(&scene, SessionOptions::default());
    let drift = size_error(&unanchored, &truth);
    eprintln!(
        "1% depth scale error, depth only: size error {:.3}%",
        drift * 100.0
    );
    assert!((0.007..0.013).contains(&drift), "size error {drift}");
    assert_eq!(unanchored.review.size_source, SizeSource::Measured);
    assert!(unanchored.review.size_check.is_none());

    let options = SessionOptions {
        known_size: Some(panel_size(&scene)),
        ..SessionOptions::default()
    };
    let (anchored, truth, alignment_anchored) = calibrate(&scene, options);
    let residual = size_error(&anchored, &truth);
    eprintln!(
        "1% depth scale error, panel size known: size error {:.3}%",
        residual * 100.0
    );
    assert!(residual < 0.002, "size error {residual}");
    assert_matches_truth(&anchored, &truth, &alignment_anchored, 0.003);
    assert_eq!(anchored.review.size_source, SizeSource::KnownDimensions);

    // The depth measurement is off by the scale error, and the check says so
    // without crossing the disagreement threshold.
    let check = anchored.review.size_check.expect("size check");
    assert!(
        (check.ratio_w - 1.01).abs() < 0.004 && (check.ratio_h - 1.01).abs() < 0.004,
        "{check:?}"
    );
    assert!(!check.disagrees());
}

#[test]
fn a_declared_size_with_the_wrong_aspect_is_refused() {
    let scene = SyntheticScene::default();
    let wrong = KnownSize::Dimensions {
        width_m: scene.screen_size_m[0],
        height_m: scene.screen_size_m[1] * 1.04,
    };
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions {
            known_size: Some(wrong),
            ..SessionOptions::default()
        },
    );
    let error = session.measure_screen(&mut |_| {}).unwrap_err();
    assert!(
        matches!(
            error,
            SessionError::Solve(SolveError::KnownSizeAspectMismatch { .. })
        ),
        "{error}"
    );

    // 1% off is within the tolerance and is stretched onto the pattern.
    let close = KnownSize::Dimensions {
        width_m: scene.screen_size_m[0],
        height_m: scene.screen_size_m[1] * 1.01,
    };
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions {
            known_size: Some(close),
            ..SessionOptions::default()
        },
    );
    session.measure_screen(&mut |_| {}).unwrap();
}

#[test]
fn overscan_blocks_readiness_only_when_edges_are_required() {
    let settings = CaptureSettings::default();
    let required = SessionOptions {
        require_visible_edges: true,
        ..SessionOptions::default()
    };

    let mut flat = open(&SyntheticScene::default(), &settings, required.clone());
    let preview = flat.preview().unwrap();
    assert_eq!(preview.edges, EdgeCheck::Visible);
    assert_eq!(preview.hint, Hint::Ready);
    assert!(preview.is_ready());

    let overscanned = SyntheticScene {
        overscan_fraction: 0.03,
        ..SyntheticScene::default()
    };
    let mut blocked = open(&overscanned, &settings, required);
    let preview = blocked.preview().unwrap();
    assert!(
        matches!(preview.edges, EdgeCheck::Cropped { sides } if sides.count() == 4),
        "{:?}",
        preview.edges
    );
    assert_eq!(preview.hint, Hint::EdgesCropped);
    assert!(!preview.is_ready());
    let error = blocked.measure_screen(&mut |_| {}).unwrap_err();
    assert!(
        matches!(error, SessionError::EdgesCropped(sides) if sides.count() == 4),
        "{error}"
    );

    // A projector-style run reports the crop but is never held up by it.
    let mut projector = open(&overscanned, &settings, SessionOptions::default());
    let preview = projector.preview().unwrap();
    assert!(matches!(preview.edges, EdgeCheck::Cropped { .. }));
    assert_eq!(preview.hint, Hint::Ready);
    projector.measure_screen(&mut |_| {}).unwrap();
}

#[test]
fn small_overscan_is_still_noticed() {
    let mut session = open(
        &SyntheticScene {
            overscan_fraction: 0.012,
            ..SyntheticScene::default()
        },
        &CaptureSettings::default(),
        SessionOptions {
            require_visible_edges: true,
            ..SessionOptions::default()
        },
    );
    assert_eq!(session.preview().unwrap().hint, Hint::EdgesCropped);
}

#[test]
fn overscan_without_a_known_size_measures_the_displayed_image() {
    let scene = SyntheticScene {
        overscan_fraction: 0.03,
        ..SyntheticScene::default()
    };
    let (cal, truth, alignment) = calibrate(&scene, SessionOptions::default());
    assert_matches_truth(&cal, &truth, &alignment, 0.003);
    // The measured size is the image, 3% larger than the panel.
    assert!((cal.review.size_m[0] / scene.screen_size_m[0] - 1.03).abs() < 0.004);
}

#[test]
fn overscan_makes_a_panel_size_disagree_with_the_measurement() {
    let scene = SyntheticScene {
        overscan_fraction: 0.03,
        ..SyntheticScene::default()
    };
    let options = SessionOptions {
        known_size: Some(panel_size(&scene)),
        ..SessionOptions::default()
    };
    let (cal, _, _) = calibrate(&scene, options);
    let check = cal.review.size_check.expect("size check");
    eprintln!(
        "3% overscan against the panel size: ratios {:.4} x {:.4}",
        check.ratio_w, check.ratio_h
    );
    assert!(check.disagrees(), "{check:?}");
    assert!(
        (check.ratio_w - 1.03).abs() < 0.004 && (check.ratio_h - 1.03).abs() < 0.004,
        "{check:?}"
    );

    // Without overscan the same declaration agrees.
    let clean = SyntheticScene::default();
    let options = SessionOptions {
        known_size: Some(panel_size(&clean)),
        ..SessionOptions::default()
    };
    let (cal, _, _) = calibrate(&clean, options);
    let check = cal.review.size_check.expect("size check");
    assert!(!check.disagrees(), "{check:?}");
    assert!((check.ratio_w - 1.0).abs() < 0.003, "{check:?}");
}

/// The ring must read as visible, never as cropped, wherever the screen is
/// shown completely, or a flat-screen user would be blocked for no reason.
#[test]
fn an_uncropped_ring_is_never_reported_cropped() {
    let default = SyntheticScene::default();
    let scenes = [
        ("default", default.clone()),
        ("steep", steep_scene()),
        (
            "far",
            SyntheticScene {
                screen_center_m: Vector3::new(0.0, 0.0, 4.0),
                screen_yaw_deg: 25.0,
                ..default.clone()
            },
        ),
        (
            "noisy",
            SyntheticScene {
                color_noise: 6.0,
                depth_noise_m: 0.004,
                ..default.clone()
            },
        ),
        (
            "rolled",
            SyntheticScene {
                camera_roll_deg: 7.0,
                camera_yaw_deg: 11.0,
                camera_pitch_deg: 9.0,
                screen_yaw_deg: -22.0,
                ..default.clone()
            },
        ),
    ];
    for (name, scene) in scenes {
        let mut session = open(
            &scene,
            &CaptureSettings::default(),
            SessionOptions::default(),
        );
        let preview = session.preview().unwrap();
        eprintln!("{name}: edges {:?}, hint {:?}", preview.edges, preview.hint);
        assert!(
            !matches!(preview.edges, EdgeCheck::Cropped { .. }),
            "{name}: {:?}",
            preview.edges
        );
        // At 55 degrees of yaw, or 4 m away on a 720p camera, the border is
        // barely a pixel wide, which the check declines to judge instead of guessing.
        if !matches!(name, "steep" | "far") {
            assert_eq!(preview.edges, EdgeCheck::Visible, "{name}");
        }
    }
}

#[test]
fn finish_measured_drops_the_declared_size_without_the_camera() {
    let scene = SyntheticScene::default();
    // A diagonal 40% too small: the declared size disagrees with the depth
    // measurement, which is what the review offers to override.
    let wrong = KnownSize::Diagonal {
        inches: scene.truth().diagonal_in() * 0.6,
    };
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions {
            known_size: Some(wrong),
            ..SessionOptions::default()
        },
    );
    session.preview().unwrap();
    session.measure_screen(&mut |_| {}).unwrap();
    session.preview_markers().unwrap();
    session.measure_markers(&mut |_| {}).unwrap();

    let declared = session.finish().unwrap();
    assert_eq!(declared.review.size_source, SizeSource::KnownDiagonal);
    assert!(declared.review.size_check.is_some_and(|c| c.disagrees()));

    let measured = session.finish_measured().unwrap();
    assert_eq!(measured.review.size_source, SizeSource::Measured);
    assert!(measured.review.size_check.is_none());
    // Dropping a size anchor must not change the gravity frame captured with
    // the screen, even though marker capture has supplied newer IMU readings.
    assert_eq!(measured.calibration.rotation, declared.calibration.rotation);
    let truth = scene.truth();
    assert!(
        size_error(&measured, &truth) < 0.01,
        "size error {}",
        size_error(&measured, &truth)
    );
    // Markers follow the new fit: they sit at their layout positions on the real screen.
    assert_matches_truth(&measured, &truth, &scene.camera_to_aligned(), 0.012);
}

#[test]
fn finish_measured_without_a_declared_size_is_finish() {
    let scene = SyntheticScene::default();
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    session.preview().unwrap();
    session.measure_screen(&mut |_| {}).unwrap();
    session.preview_markers().unwrap();
    session.measure_markers(&mut |_| {}).unwrap();
    assert_eq!(
        session.finish().unwrap().calibration.homography,
        session.finish_measured().unwrap().calibration.homography
    );
}

#[test]
fn calibration_export_rejects_singular_maps_nonfinite_markers_and_invalid_rotations() {
    let scene = SyntheticScene::default();
    let mut session = open(
        &scene,
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    session.measure_screen(&mut |_| {}).unwrap();
    let mut fit = session.screen_fit().unwrap().clone();
    let mut markers = [Point2::origin(); 6];
    fit.unit_to_screen = Matrix3::zeros();
    odyssey_autocalib::solve::build_calibration(&fit, &markers).unwrap_err();
    fit = session.screen_fit().unwrap().clone();
    markers[0].x = f64::NAN;
    odyssey_autocalib::solve::build_calibration(&fit, &markers).unwrap_err();
    markers[0].x = f64::MAX;
    odyssey_autocalib::solve::build_calibration(&fit, &markers).unwrap_err();
    fit.screen_from_aligned.rotation = Matrix3::new(-1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0);
    assert!(matches!(
        odyssey_autocalib::solve::build_calibration(&fit, &[Point2::origin(); 6]),
        Err(SolveError::DegeneratePose)
    ));
}

/// What an ultra short throw projector shows on a screen with waves. Its lens bends the picture by
/// `bend`, see [`Projection::bent`].
fn projector(bend: f64) -> SyntheticScene {
    let [w, h] = [2.2, 2.2 * 9.0 / 16.0];
    let corners = [
        [0.012, -0.004],
        [w - 0.02, 0.01],
        [w + 0.008, h],
        [-0.01, h - 0.015],
    ];
    let lens = Point3::new(w / 2.0, 1.23 * h, -0.27 * h);
    let wave = Wave {
        height_m: 0.003,
        turns: [8.0, 0.8],
        start: 0.5,
    };
    let projection = Projection::new([w, h], lens, corners.map(Point2::from), vec![wave]).unwrap();
    SyntheticScene {
        screen_size_m: [w, h],
        screen_center_m: Vector3::new(0.0, 0.0, 2.4),
        projection: Some(projection.bent(bend)),
        ..SyntheticScene::default()
    }
}

const PROJECTED: fn() -> SessionOptions = || SessionOptions {
    picture: Picture::Projected,
    ..SessionOptions::default()
};

/// How far places in the picture are from where they should be to the markers, in meters.
fn shape_error(cal: &ScreenCalibration<f32>, scene: &SyntheticScene) -> f64 {
    let (cal, markers_m) = (cal.cast::<f64>(), scene.truth().markers_m);
    let projection = scene.projection.as_ref().unwrap();
    let [w, h] = scene.screen_size_m;
    let shares = [0.05, 0.25, 0.5, 0.75, 0.95];
    let places = shares.into_iter().flat_map(|u| shares.map(|v| (u, v)));
    let mut worst: f64 = 0.0;
    for (u, v) in places {
        let measured = cal.point_at_uv(Point2::new(u, v)).unwrap();
        let place = projection.place_of(Point2::new(u * w, v * h)).unwrap();
        for (got, want) in cal.object_points.iter().zip(&markers_m) {
            worst = worst.max(((measured - got).norm() - (place - want).norm()).abs());
        }
    }
    worst
}

#[test]
fn a_projected_picture_is_measured_as_it_is() {
    for bend in [0.0, -0.05, 0.05] {
        let scene = projector(bend);
        let (cal, ..) = calibrate(&scene, PROJECTED());
        let measured = cal.calibration;
        measured.validate().unwrap();
        assert_eq!(cal.review.dots_used, cal.review.dots_expected);
        // It must not be taken for a cropped one.
        assert_eq!(cal.review.edges, EdgeCheck::Unknown);
        let error = shape_error(&measured, &scene);
        assert!(error < 0.008, "bend {bend}: {error} m");
        let flat = ScreenCalibration {
            surface: None,
            ..measured
        };
        let flat_error = shape_error(&flat, &scene);
        assert!(
            flat_error > 1.5 * error,
            "bend {bend}: {flat_error} m, not {error} m"
        );
    }
}

/// Its dots fit a homography about as well with half of them taken for their neighbors.
#[test]
fn a_picture_that_is_bent_too_much_is_refused() {
    for bend in [-0.07, -0.08] {
        let mut session = open(&projector(bend), &CaptureSettings::default(), PROJECTED());
        assert_ne!(session.preview().unwrap().hint, Hint::Ready, "bend {bend}");
        let error = session.measure_screen(&mut |_| {}).unwrap_err();
        assert!(
            matches!(error, SessionError::Solve(SolveError::PatternNotFound(_))),
            "bend {bend}: {error}"
        );
    }
}

#[test]
fn a_declared_size_only_scales_a_projected_picture() {
    let scene = projector(-0.01);
    let measured = calibrate(&scene, PROJECTED()).0.calibration;
    let options = SessionOptions {
        known_size: Some(panel_size(&scene)),
        ..PROJECTED()
    };
    let (scaled, ..) = calibrate(&scene, options);
    assert_eq!(scaled.review.size_source, SizeSource::KnownDimensions);
    let places = |cal: &ScreenCalibration<f32>| cal.surface.clone().unwrap().positions_m;
    let (from, to) = (places(&measured), places(&scaled.calibration));
    let last = from.len() - 1;
    let scale = to[last][0] / from[last][0];
    assert!((scale - 1.0).abs() < 0.02, "{scale}");
    for (from, to) in from.iter().zip(&to) {
        for axis in 0..2 {
            assert!(
                (from[axis] * scale - to[axis]).abs() < 1e-4,
                "{from:?} {to:?}"
            );
        }
    }
}

/// Measures `scene` with the camera `sides` degrees to the side of the screen's middle, one after
/// the other.
fn calibrate_from(scene: &SyntheticScene, sides: &[f64]) -> Result<Calibration, SessionError> {
    let options = if scene.projection.is_some() {
        PROJECTED()
    } else {
        SessionOptions::default()
    };
    let mut kept = None;
    for (&side, number) in sides.iter().zip(1..) {
        let from_here = SyntheticScene {
            screen_yaw_deg: side,
            seed: scene.seed + number,
            ..scene.clone()
        };
        let mut session = open(&from_here, &CaptureSettings::default(), options.clone());
        if let Some(kept) = kept.take() {
            assert_eq!(session.go_on_from(kept) as u64, number - 1);
        }
        let preview = session.preview()?;
        assert_eq!(preview.hint, Hint::Ready, "spot {number}");
        let seen = preview.side_deg.unwrap();
        assert!((seen - side).abs() < 3.0, "{seen} degrees, not {side}");
        session.measure_screen(&mut |_| {})?;
        session.measure_markers(&mut |_| {})?;
        if number as usize == sides.len() {
            return session.finish();
        }
        session.keep_spot()?;
        kept = Some(session.take_spots());
    }
    unreachable!("there is a spot")
}

/// The movement and scaling that take `from` to `to` best. A tracker only sees directions, so the
/// scale doesn't change where it aims.
fn best_fit(from: &[Point3<f64>; 6], to: &[Point3<f64>; 6]) -> Similarity3<f64> {
    let middle =
        |points: &[Point3<f64>; 6]| points.iter().map(|p| p.coords).sum::<Vector3<f64>>() / 6.0;
    let (a, b) = (middle(from), middle(to));
    let pairs = || {
        from.iter()
            .zip(to)
            .map(|(p, q)| (p.coords - a, q.coords - b))
    };
    let spread: Matrix3<f64> = pairs().map(|(p, q)| q * p.transpose()).sum();
    let svd = spread.svd(true, true);
    let (u, v) = (svd.u.unwrap(), svd.v_t.unwrap());
    let keep = Matrix3::from_diagonal(&Vector3::new(1.0, 1.0, (u * v).determinant().signum()));
    let rotation = Rotation3::from_matrix_unchecked(u * keep * v);
    let along: f64 = pairs().map(|(p, q)| q.dot(&(rotation * p))).sum();
    let scale = along / pairs().map(|(p, _)| p.norm_squared()).sum::<f64>();
    Similarity3::from_parts(
        Translation3::from(b - rotation * a * scale),
        rotation.into(),
        scale,
    )
}

/// How far from its target a perfect tracker aims, in meters: from the left, the middle and the
/// right, at places all over the picture. The root of the mean square and the most.
fn aim_error(cal: &ScreenCalibration<f32>, scene: &SyntheticScene) -> (f64, f64) {
    let cal = cal.cast::<f64>();
    let [w, h] = scene.screen_size_m;
    let shown_at = |u: f64, v: f64| match &scene.projection {
        Some(projection) => projection.place_of(Point2::new(u * w, v * h)).unwrap(),
        None => Point3::new(u * w, v * h, 0.0),
    };
    let standoff = Vector3::z() * scene.marker_standoff_m;
    let truth = scene.truth().markers_m.map(|marker| marker - standoff);
    let ours = cal.object_points.map(|ours| {
        let distance = |p: &&Point3<f64>| (*p - ours).norm();
        *truth
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .unwrap()
    });
    let moved = best_fit(&ours, &cal.object_points);
    let (mut squares, mut count, mut most) = (0.0, 0.0, 0.0_f64);
    for side in [-0.2, 0.5, 1.2] {
        let shooter = Point3::new(side * w, 0.6 * h, -1.2 * w);
        for u in [0.05, 0.25, 0.5, 0.75, 0.95] {
            for v in [0.05, 0.25, 0.5, 0.75, 0.95] {
                let place = shown_at(u, v);
                let (from, toward) = (moved * shooter, moved * (place - shooter));
                let (aim, _) = cal.aim_from_ray(&from.coords, &toward).unwrap();
                let miss = ((aim.x - u) * w).hypot((aim.y - v) * h);
                squares += miss * miss;
                count += 1.0;
                most = most.max(miss);
            }
        }
    }
    ((squares / count).sqrt(), most)
}

/// [`projector`] with waves this high.
fn wavy(height_m: f64) -> SyntheticScene {
    let flat = projector(0.0);
    let [w, h] = flat.screen_size_m;
    let corners = [
        [0.012, -0.004],
        [w - 0.02, 0.01],
        [w + 0.008, h],
        [-0.01, h - 0.015],
    ];
    let lens = Point3::new(w / 2.0, 1.23 * h, -0.27 * h);
    let wave = Wave {
        height_m,
        turns: [8.0, 0.8],
        start: 0.5,
    };
    let projection = Projection::new([w, h], lens, corners.map(Point2::from), vec![wave]);
    SyntheticScene { projection, ..flat }
}

const THREE_SPOTS: [f64; 3] = [0.0, -30.0, 30.0];

/// From one spot, a wave looks like something a little to the side, which is wrong from anywhere
/// else.
#[test]
fn three_spots_measure_the_waves_of_a_screen() {
    for (height_m, most) in [(0.0, 0.002), (0.008, 0.006)] {
        let scene = wavy(height_m);
        let one = calibrate_from(&scene, &[0.0]).unwrap();
        let three = calibrate_from(&scene, &THREE_SPOTS).unwrap();
        three.calibration.validate().unwrap();
        assert_eq!(one.review.uneven_m, None);
        let uneven = three.review.uneven_m.unwrap();
        // The waves go as far forward as back.
        assert!((uneven - 2.0 * height_m).abs() < 0.004, "{uneven} m");
        let (from_one, _) = aim_error(&one.calibration, &scene);
        let (from_three, worst) = aim_error(&three.calibration, &scene);
        assert!(worst < most, "waves of {height_m} m: {worst} m");
        // A flat screen loses nothing.
        let share = if height_m > 0.0 { 0.6 } else { 1.05 };
        assert!(
            from_three < share * from_one,
            "waves of {height_m} m: {from_three} m, not {from_one} m"
        );
    }
}

/// One spot takes a marker in front of the screen for one a little to the side.
#[test]
fn three_spots_see_that_markers_stick_out() {
    for standoff in [-0.03, 0.0, 0.01] {
        let scene = SyntheticScene {
            screen_yaw_deg: 0.0,
            marker_standoff_m: standoff,
            ..SyntheticScene::default()
        };
        let one = calibrate_from(&scene, &[0.0]).unwrap();
        let three = calibrate_from(&scene, &THREE_SPOTS).unwrap();
        assert_eq!(three.calibration.surface, None);
        assert_eq!(three.review.uneven_m, None);
        assert_eq!(one.review.marker_error_m, None);
        assert!(three.review.marker_error_m.unwrap() < 0.003);
        for marker in &three.calibration.object_points {
            let z = f64::from(marker.z);
            assert!((z + standoff).abs() < 0.002, "{z} m, not {} m", -standoff);
        }
        let (_, worst) = aim_error(&three.calibration, &scene);
        assert!(worst < 0.001, "{standoff} m in front: {worst} m");
        let (from_one, _) = aim_error(&one.calibration, &scene);
        assert!(from_one > 0.3 * standoff.abs(), "{from_one} m");
    }
}

/// The camera can be opened again between spots, and one bad spot doesn't cost the good ones.
#[test]
fn a_spot_that_does_not_fit_leaves_the_earlier_ones() {
    let scene = |screen_yaw_deg| SyntheticScene {
        screen_yaw_deg,
        ..SyntheticScene::default()
    };
    let measured = |scene: &SyntheticScene, kept| {
        let mut session = open(
            scene,
            &CaptureSettings::default(),
            SessionOptions::default(),
        );
        if let Some(kept) = kept {
            session.go_on_from(kept);
        }
        session.measure_screen(&mut |_| {}).unwrap();
        session.measure_markers(&mut |_| {}).unwrap();
        session
    };
    let mut first = measured(&scene(0.0), None);
    assert_eq!(first.keep_spot().unwrap(), 1);
    assert!(matches!(
        first.finish(),
        Err(SessionError::ScreenNotMeasured)
    ));

    // The picture is larger now, so the markers are 3 cm from where they were in it.
    let moved = SyntheticScene {
        overscan_fraction: 0.05,
        ..scene(-30.0)
    };
    let mut second = measured(&moved, Some(first.take_spots()));
    let error = second.keep_spot().unwrap_err();
    assert!(
        matches!(error, SessionError::Spots(SpotsError::OtherMarkers)),
        "{error}"
    );
    let kept = second.take_spots();
    assert_eq!(kept.len(), 1);
    let mut second = measured(&scene(-30.0), Some(kept));
    assert_eq!(second.keep_spot().unwrap(), 2);

    // Another camera doesn't know where the first one stood.
    let mut other = scene(0.0);
    other.geometry.color.fx *= 1.01;
    let mut other = open(
        &other,
        &CaptureSettings::default(),
        SessionOptions::default(),
    );
    assert_eq!(other.go_on_from(second.take_spots()), 0);
}

#[test]
fn several_spots_keep_the_size_and_which_way_is_down() {
    let scene = SyntheticScene {
        screen_pitch_deg: 6.0,
        camera_pitch_deg: 3.0,
        camera_roll_deg: -4.0,
        screen_center_m: Vector3::new(0.0, 0.0, 2.8),
        ..wavy(0.003)
    };
    let one = calibrate_from(&scene, &[0.0]).unwrap();
    let three = calibrate_from(&scene, &THREE_SPOTS).unwrap();
    assert!(three.review.gravity_aligned);
    assert_eq!(three.review.size_source, SizeSource::Measured);
    for (one, three) in one.review.size_m.iter().zip(three.review.size_m) {
        assert!((one / three - 1.0).abs() < 0.005, "{one} m and {three} m");
    }
    let truth = scene.truth().calibration(&scene.camera_to_aligned());
    let off = |cal: &Calibration| {
        let (ours, truth) = (cal.calibration.rotation, truth.rotation);
        (ours * Vector3::y())
            .angle(&(truth * Vector3::y()))
            .to_degrees()
    };
    assert!(off(&three) < 0.5, "{} degrees off", off(&three));
    let down = three.calibration.rotation * Vector3::y();
    assert!(down.angle(&Vector3::y()).to_degrees() > 5.0);
}

#[test]
fn spots_that_say_nothing_new_are_refused() {
    let error = calibrate_from(&wavy(0.003), &[0.0, 5.0, -5.0]).unwrap_err();
    assert!(
        matches!(error, SessionError::Spots(SpotsError::TooClose { degrees }) if degrees < 12.0),
        "{error}"
    );
}
