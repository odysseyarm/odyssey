//! Calibrates known cameras and real pictures.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use nalgebra::{Isometry3, Translation3, UnitQuaternion, Vector2};
use odyssey_lens_calibration::{
    CalibrationError, Camera, MonoCalibration, Observation, Pattern, Sensor, StereoView, Target,
    detect, load_image, solve_mono, solve_stereo, straighten,
};

mod scene;
use scene::{Noise, circles, corners, picture, poses};

static RUN: AtomicBool = AtomicBool::new(false);
const PAJ_NF: Sensor = Sensor::Paj7025NearField;
const PAJ_WF: Sensor = Sensor::Paj7025WideField;
const PAG: Sensor = Sensor::Pag7665;

fn board() -> Target {
    Target::default()
}

fn dots(rows: u16, cols: u16, pitch_mm: f64, circle_mm: f64) -> Target {
    Target {
        pattern: Pattern::AsymmetricCircles,
        rows,
        cols,
        pitch_mm,
        circle_mm,
    }
}

fn lite1() -> Camera {
    Camera {
        focal: Vector2::new(201.2, 200.7),
        center: Vector2::new(158.0, 121.0),
        distortion: [-0.015, 0.05, 0.002, -0.001, -0.02],
    }
}

fn wide() -> Camera {
    Camera {
        focal: Vector2::new(38.8, 38.7),
        center: Vector2::new(48.0, 50.0),
        distortion: [0.012, -0.04, 0.0, 0.0, 0.008],
    }
}

fn near() -> Camera {
    Camera {
        focal: Vector2::new(149.0, 148.5),
        center: Vector2::new(49.0, 50.0),
        distortion: [0.0; 5],
    }
}

/// How far apart two cameras see the same directions, in pixels, at worst over the picture.
fn difference(found: &MonoCalibration, camera: &Camera) -> f64 {
    let (width, height) = found.sensor.resolution();
    let mut worst = 0.0_f64;
    for x in (0..width).step_by(8) {
        for y in (0..height).step_by(8) {
            let pixel = Vector2::new(f64::from(x), f64::from(y));
            let seen = found.camera().project(&camera.undistort(&pixel).push(1.0));
            worst = worst.max((seen - pixel).norm());
        }
    }
    worst
}

/// Largest distance between found and true points, or `None` if the target was not found.
fn worst_error(found: Option<&Observation>, truth: &Observation) -> Option<f64> {
    let distances = found?
        .image
        .iter()
        .zip(&truth.image)
        .map(|(found, truth)| (Vector2::from(*found) - Vector2::from(*truth)).norm());
    Some(distances.fold(0.0, f64::max))
}

#[test]
fn a_chessboard_is_found_and_its_corners_are_exact() {
    for (camera, sensor, most) in [(lite1(), PAG, 0.6), (near(), PAJ_NF, 0.5)] {
        let resolution = sensor.resolution();
        let target = board();
        let mut found = 0;
        for (seed, pose) in (0..).zip(poses(&target, &camera, resolution, 24)) {
            let pixels = picture(&target, &camera, &pose, resolution, seed);
            let truth = corners(&target, &camera, &pose, 0.0, &mut Noise::new(0));
            let seen = detect(&pixels, resolution, &target).unwrap();
            if let Some(error) = worst_error(seen.as_ref(), &truth) {
                assert!(error < most, "picture {seed}: {error} px");
                found += 1;
            }
        }
        assert!(found >= 22, "{sensor:?}: found {found} of 24");
    }
}

#[test]
fn circles_are_found_and_their_middles_are_exact() {
    for (camera, sensor, target) in [
        (lite1(), PAG, dots(5, 3, 12.0, 9.0)),
        (near(), PAJ_NF, dots(5, 2, 15.0, 12.0)),
    ] {
        let resolution = sensor.resolution();
        for (seed, pose) in (0..).zip(poses(&target, &camera, resolution, 24)) {
            let pixels = picture(&target, &camera, &pose, resolution, seed);
            let truth = circles(&target, &camera, &pose);
            let seen = detect(&pixels, resolution, &target).unwrap();
            let error = worst_error(seen.as_ref(), &truth);
            assert!(
                error.is_some_and(|error| error < 0.05),
                "picture {seed}: {error:?}"
            );
        }
    }
}

#[test]
fn a_picture_without_the_target_has_none() {
    let target = board();
    let gray = vec![128; 98 * 98];
    assert_eq!(detect(&gray, PAJ_NF.resolution(), &target).unwrap(), None);
    assert_eq!(
        detect(&gray, PAJ_NF.resolution(), &dots(5, 3, 12.0, 9.0)).unwrap(),
        None
    );
    // Another board is not it either.
    let pose = &poses(&target, &lite1(), PAG.resolution(), 1)[0];
    let pixels = picture(&target, &lite1(), pose, PAG.resolution(), 0);
    let larger = Target { cols: 9, ..target };
    assert_eq!(detect(&pixels, PAG.resolution(), &larger).unwrap(), None);
    assert!(matches!(
        detect(&gray, PAG.resolution(), &larger),
        Err(CalibrationError::InvalidImageBuffer)
    ));
}

#[test]
fn a_camera_is_recovered_from_a_chessboard() {
    let target = board();
    for (camera, sensor) in [(lite1(), PAG), (wide(), PAJ_WF), (near(), PAJ_NF)] {
        let views: Vec<_> = poses(&target, &camera, sensor.resolution(), 12)
            .iter()
            .map(|pose| corners(&target, &camera, pose, 0.0, &mut Noise::new(0)))
            .collect();
        let found = solve_mono(&views, &target, sensor, &RUN).unwrap();
        assert!(found.rms < 1e-6, "{}", found.rms);
        assert!(difference(&found, &camera) < 1e-3, "{found:?}");
    }
}

#[test]
fn a_camera_is_recovered_from_circles() {
    let target = dots(5, 3, 12.0, 9.0);
    for (camera, sensor) in [
        (
            Camera {
                distortion: [-0.015, 0.05, 0.0, 0.0, -0.02],
                ..lite1()
            },
            PAG,
        ),
        (near(), PAJ_NF),
    ] {
        let views: Vec<_> = poses(&target, &camera, sensor.resolution(), 12)
            .iter()
            .map(|pose| circles(&target, &camera, pose))
            .collect();
        let found = solve_mono(&views, &target, sensor, &RUN).unwrap();
        // A bent circle is not quite an ellipse, which the solver leaves out.
        assert!(found.rms < 0.02, "{}", found.rms);
        assert!(
            (found.matrix[0] / camera.focal.x - 1.0).abs() < 1e-3,
            "{found:?}"
        );
    }
}

#[test]
fn the_place_of_two_cameras_is_recovered() {
    let between = Isometry3::from_parts(
        Translation3::new(0.004, -0.0225, 0.001),
        UnitQuaternion::from_euler_angles(0.02, -0.03, 0.01),
    );
    for (target, circle) in [(board(), false), (dots(5, 3, 12.0, 9.0), true)] {
        let see = |camera: &Camera, pose: &Isometry3<f64>| {
            if circle {
                circles(&target, camera, pose)
            } else {
                corners(&target, camera, pose, 0.0, &mut Noise::new(0))
            }
        };
        let near_poses = poses(&target, &near(), PAJ_NF.resolution(), 10);
        let near_views: Vec<_> = near_poses.iter().map(|pose| see(&near(), pose)).collect();
        let views: Vec<_> = near_poses
            .iter()
            .zip(&near_views)
            .map(|(pose, near_view)| StereoView {
                wide: see(&wide(), &(between.inverse() * pose)),
                near: near_view.clone(),
            })
            .collect();
        let known = |camera: Camera, sensor| MonoCalibration {
            sensor,
            matrix: [
                camera.focal.x,
                0.0,
                camera.center.x,
                0.0,
                camera.focal.y,
                camera.center.y,
                0.0,
                0.0,
                1.0,
            ],
            distortion: camera.distortion,
            rms: 0.0,
            view_errors: Vec::new(),
        };
        let found = solve_stereo(
            &views,
            &target,
            &known(wide(), PAJ_WF),
            &known(near(), PAJ_NF),
            &RUN,
        )
        .unwrap();
        let place = nalgebra::Vector3::from(found.translation) - between.translation.vector;
        assert!(place.norm() < 1e-4, "{found:?}");
        let turn = nalgebra::Matrix3::from_row_slice(&found.rotation)
            - between.rotation.to_rotation_matrix().matrix();
        assert!(turn.norm() < 1e-3, "{found:?}");
    }
}

#[test]
fn real_pictures_fit_as_well_as_with_opencv() {
    // Focal length and typical error in pixels with OpenCV's blob detector and the same lens model.
    for (folder, target, sensor, focal, rms) in [
        ("nf_3x5", dots(5, 3, 12.0, 9.0), PAJ_NF, 148.20, 0.0703),
        ("nf_2x5", dots(5, 2, 15.0, 12.0), PAJ_NF, 142.46, 0.0692),
        ("wf_3x5", dots(5, 3, 12.0, 9.0), PAJ_WF, 38.45, 0.1166),
        ("pag_3x5", dots(5, 3, 12.0, 9.0), PAG, 201.85, 0.2334),
    ] {
        // Tests run in the folder of their crate.
        let folder = Path::new("tests/pictures").join(folder);
        let mut files: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "png"))
            .collect();
        files.sort();
        assert_eq!(files.len(), 8, "{}", folder.display());
        let views: Vec<_> = files
            .iter()
            .map(|file| {
                let (width, height, pixels) = load_image(file).unwrap();
                assert_eq!((width, height), sensor.resolution());
                let found = detect(&pixels, (width, height), &target).unwrap();
                found.unwrap_or_else(|| panic!("no target in {}", file.display()))
            })
            .collect();
        let found = solve_mono(&views, &target, sensor, &RUN).unwrap();
        assert!(
            found.rms < rms * 1.05,
            "{}: {}",
            folder.display(),
            found.rms
        );
        assert!(
            (found.matrix[0] / focal - 1.0).abs() < 0.01,
            "{}: {found:?}",
            folder.display()
        );
    }
}

#[test]
fn views_that_say_nothing_are_an_error() {
    let target = board();
    let pose = &poses(&target, &near(), PAJ_NF.resolution(), 1)[0];
    let view = corners(&target, &near(), pose, 0.0, &mut Noise::new(0));
    let solve = |views: &[Observation], cancel: bool| {
        solve_mono(views, &target, PAJ_NF, &AtomicBool::new(cancel))
    };
    let views = [view.clone(), view.clone(), view.clone()];
    assert!(matches!(
        solve(&views[..2], false),
        Err(CalibrationError::InvalidInput(_))
    ));
    assert!(matches!(
        solve(&views, true),
        Err(CalibrationError::Cancelled)
    ));
    let same = Observation {
        image: vec![[4.0, 4.0]; 48],
    };
    solve(&[same.clone(), same.clone(), same], false).unwrap_err();
    let mut short = view;
    short.image.pop();
    solve(&[short.clone(), short.clone(), short], false).unwrap_err();
}

#[test]
fn a_straightened_picture_is_what_a_plain_camera_sees() {
    let target = board();
    let bent = Camera {
        distortion: [-0.2, 0.05, 0.0, 0.0, 0.0],
        ..lite1()
    };
    let plain = Camera {
        distortion: [0.0; 5],
        ..bent
    };
    let pose = &poses(&target, &plain, PAG.resolution(), 1)[0];
    let straight = straighten(
        &picture(&target, &bent, pose, PAG.resolution(), 0),
        PAG.resolution(),
        &bent,
    )
    .unwrap();
    let truth = corners(&target, &plain, pose, 0.0, &mut Noise::new(0));
    let seen = detect(&straight, PAG.resolution(), &target).unwrap();
    let error = worst_error(seen.as_ref(), &truth);
    assert!(error.is_some_and(|error| error < 0.6), "{error:?}");
}
