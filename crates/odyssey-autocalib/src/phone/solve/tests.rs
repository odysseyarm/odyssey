use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};

use super::*;
use crate::pattern::{Correspondence, Detection, DetectionQuality, EdgeCheck, Pattern};
use crate::phone::MarkerLight;
use crate::plane::fit_homography;

/// A 65 inch TV.
const SIZE_M: [f64; 2] = [1.44, 0.81];
const PHOTO_PX: (u32, u32) = (4032, 3024);

/// Six markers on the top and bottom edges, a little in front of or behind the glass.
const MARKERS: [[f64; 3]; 6] = [
    [0.27, -0.032, 0.004],
    [0.73, -0.045, -0.006],
    [1.16, -0.030, 0.008],
    [1.14, 0.846, -0.003],
    [0.70, 0.851, 0.010],
    [0.30, 0.842, -0.008],
];

/// The flux and tint of a marker's light.
const LIGHT: (f64, [f64; 2]) = (-4.5, [0.15, 0.2]);

/// A phone unlike the nominal one, and how well its photos are read.
struct Phone {
    focal_share: f64,
    distortion: [f64; 2],
    dot_noise_px: f64,
    light_noise_px: f64,
}

const PHONE: Phone = Phone {
    focal_share: 0.70,
    distortion: [0.02, -0.03],
    dot_noise_px: 0.1,
    light_noise_px: 0.4,
};

impl Phone {
    /// What a photo from `yaw` degrees to the side shows of `points`, which lie around the
    /// screen in meters. The phone aims a little off and stabilization shifts the image.
    fn photo(&self, yaw: f64, points: &[[f64; 3]], rng: &mut StdRng) -> Photo {
        let mut wobble = |size: f64| rng.random_range(-size..size);
        let rotation = Rotation3::from_euler_angles(
            0.05 + wobble(0.03),
            yaw.to_radians() + wobble(0.03),
            wobble(0.05),
        );
        let translation = Vector3::new(wobble(0.05), wobble(0.05), 2.3 + wobble(0.1));
        let focal = self.focal_share * f64::from(PHOTO_PX.0) * (1.0 + wobble(0.004));
        let center = Vector2::new(2015.5 + wobble(15.0), 1511.5 + wobble(15.0));
        let middle = Vector3::new(SIZE_M[0] / 2.0, SIZE_M[1] / 2.0, 0.0);
        let mut pixel = |point: Vector3<f64>, noise: f64| {
            let p = rotation * (point - middle) + translation;
            let n = p.xy() / p.z;
            let r2 = n.norm_squared();
            let [k1, k2] = self.distortion;
            let at = focal * (1.0 + k1 * r2 + k2 * r2 * r2) * n + center;
            Point2::from(at + Vector2::new(wobble(noise), wobble(noise)))
        };

        let pattern = Pattern::with_code(SIZE_M[0] / SIZE_M[1]);
        let correspondences: Vec<Correspondence> = pattern
            .dots()
            .iter()
            .enumerate()
            .filter(|(_, dot)| !dot.covered)
            .map(|(index, dot)| {
                let on_glass = Vector3::new(dot.u * SIZE_M[0], dot.v * SIZE_M[1], 0.0);
                let at = pixel(on_glass, self.dot_noise_px);
                Correspondence {
                    index,
                    pattern: Point2::new(dot.u, dot.v),
                    pixel: at,
                    centroid: at,
                    raw: at,
                }
            })
            .collect();
        let from: Vec<_> = correspondences.iter().map(|c| c.pattern).collect();
        let to: Vec<_> = correspondences.iter().map(|c| c.pixel).collect();
        let homography = fit_homography(&from, &to).unwrap();
        let back = homography.try_inverse().unwrap();
        let lights = points
            .iter()
            .map(|&point| {
                let center = pixel(Vector3::from(point), self.light_noise_px);
                let uv = crate::plane::apply_homography(&back, center).unwrap();
                MarkerLight {
                    center,
                    on_screen: Point2::new(uv.x * SIZE_M[0] / SIZE_M[1], uv.y),
                    diameter_px: 16.0,
                    contrast: 200.0,
                    flux: LIGHT.0,
                    tint: LIGHT.1,
                }
            })
            .collect();
        Photo {
            screen: Detection {
                quality: DetectionQuality {
                    matched: correspondences.len(),
                    expected: pattern.shown_dots(),
                    rms_px: 0.0,
                    spacing_px: 0.0,
                    blobs: 0,
                },
                correspondences,
                homography,
                quad_px: [Point2::origin(); 4],
            },
            lights,
            edges: EdgeCheck::Visible,
            size_px: PHOTO_PX,
        }
    }

    fn photos(&self, yaws: &[f64], points: &[[f64; 3]], seed: u64) -> Vec<Photo> {
        let mut rng = StdRng::seed_from_u64(seed);
        yaws.iter()
            .map(|&yaw| self.photo(yaw, points, &mut rng))
            .collect()
    }
}

/// Mean distance in meters between the fitted markers and the true ones.
fn marker_error(fit: &PhoneFit) -> f64 {
    let nearest = |m: &Point3<f64>| {
        let distance = |t: &[f64; 3]| (m - Point3::from(*t)).norm();
        MARKERS.iter().map(distance).fold(f64::INFINITY, f64::min)
    };
    fit.markers_m.iter().map(nearest).sum::<f64>() / 6.0
}

#[test]
fn perfect_photos_give_the_markers_exactly() {
    let phone = Phone {
        dot_noise_px: 1e-9,
        light_noise_px: 1e-9,
        ..PHONE
    };
    let fit = solve(SIZE_M, &phone.photos(&[-35.0, 0.0, 35.0], &MARKERS, 1)).unwrap();
    // The expected ranges pull the lens and the markers very slightly toward the nominal ones.
    assert!(marker_error(&fit) < 5e-5, "{fit:#?}");
    assert!(fit.rms_px < 0.01, "{fit:#?}");
}

#[test]
fn three_noisy_photos_place_the_markers_within_a_millimeter() {
    let mut worst: f64 = 0.0;
    for seed in 0..10 {
        let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, seed);
        let fit = solve(SIZE_M, &photos).unwrap();
        worst = worst.max(marker_error(&fit));
        assert!((60.0..80.0).contains(&fit.spread_deg), "{fit:#?}");
    }
    assert!(worst < 1e-3, "{worst} m");
}

#[test]
fn the_calibration_maps_the_screen_and_keeps_the_markers_depth() {
    let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 3);
    let fit = solve(SIZE_M, &photos).unwrap();
    let calibration = fit.calibration();
    calibration.validate().unwrap();
    let corner = calibration.homography * Vector3::new(1.44, 0.81, 1.0);
    assert!((corner - Vector3::new(1.0, 1.0, 1.0)).norm() < 1e-6);
    for (saved, fitted) in calibration.object_points.iter().zip(&fit.markers_m) {
        assert_eq!(*saved, fitted.cast());
    }
    assert!(fit.markers_m.iter().any(|m| m.z > 0.005));
    assert!(fit.markers_m.iter().any(|m| m.z < -0.005));
    // The tracker's order: the row's ends are markers 1 and 2, with marker 3 between them.
    let [_, left, right, middle, ..] = fit.markers_m;
    assert!(left.x < middle.x && middle.x < right.x, "{fit:#?}");
}

#[test]
fn the_expected_error_is_honest() {
    let mut squares = Vec::new();
    for seed in 0..20 {
        let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, seed);
        let fit = solve(SIZE_M, &photos).unwrap();
        squares.push((marker_error(&fit) / fit.error_m).powi(2));
    }
    // `error_m` is for the least certain marker, so the typical one does better.
    let ratio = (squares.iter().sum::<f64>() / squares.len() as f64).sqrt();
    assert!((0.1..1.0).contains(&ratio), "{ratio}");
}

#[test]
fn a_few_dots_far_off_change_little() {
    let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 4);
    for photo in &mut photos {
        for dot in photo.screen.correspondences.iter_mut().step_by(12) {
            dot.pixel += Vector2::new(6.0, -4.0);
        }
    }
    let fit = solve(SIZE_M, &photos).unwrap();
    assert!(marker_error(&fit) < 1e-3, "{fit:#?}");
}

/// Whatever the lights look like, only the markers stay in the same place near the glass.
#[test]
fn lamps_behind_the_screen_and_reflections_are_not_markers() {
    // Lamps 40 and 15 cm behind the screen, seen past its edge.
    let mut points = MARKERS.to_vec();
    points.extend([[1.62, 0.4, 0.4], [0.5, -0.1, 0.15]]);
    let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &points, 5);
    // A reflection moves along the bezel as the phone does.
    for (i, photo) in photos.iter_mut().enumerate() {
        let mut light = photo.lights[0];
        light.center.x += 200.0 * i as f64 + 90.0;
        light.on_screen.x += 0.1 * i as f64;
        photo.lights.push(light);
    }
    let fit = solve(SIZE_M, &photos).unwrap();
    assert!(marker_error(&fit) < 1e-3, "{fit:#?}");
}

#[test]
fn a_standby_light_is_told_from_the_markers_by_its_look() {
    let mut points = MARKERS.to_vec();
    points.push([1.46, 0.5, 0.0]);
    let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &points, 5);
    assert_eq!(solve(SIZE_M, &photos), Err(PhoneError::LookAlikes));

    for photo in &mut photos {
        photo.lights[6].tint = [-0.1, 0.0];
    }
    let fit = solve(SIZE_M, &photos).unwrap();
    assert!(marker_error(&fit) < 1e-3, "{fit:#?}");

    // It does not take the place of a hidden marker either.
    for photo in &mut photos {
        photo.lights.remove(2);
    }
    assert_eq!(
        solve(SIZE_M, &photos),
        Err(PhoneError::Markers { found: 5 })
    );
}

/// Then six lights look alike and stay in place, but one of them is not a marker.
#[test]
fn a_light_like_a_marker_does_not_take_the_place_of_a_hidden_one() {
    let mut points = MARKERS.to_vec();
    points.push([1.46, 0.5, 0.0]);
    for hidden_in in 0..3 {
        let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &points, 5);
        // Markers are not all the same, and the other light differs from them more.
        for photo in &mut photos {
            for (light, brighter) in photo.lights.iter_mut().zip([-0.5, 0.5].repeat(3)) {
                light.flux += brighter * FLUX_SD;
            }
            photo.lights[6].flux += 4.5 * FLUX_SD;
        }
        photos[hidden_in].lights.remove(2);
        // Something else near the hidden marker must not make it look found.
        let mut speck = photos[hidden_in].lights[1];
        speck.center += photos[hidden_in].lights[1].center - photos[hidden_in].lights[0].center;
        photos[hidden_in].lights.push(speck);
        assert_eq!(
            solve(SIZE_M, &photos),
            Err(PhoneError::Hidden { photo: hidden_in })
        );
    }
}

/// Two markers can't be in the same place.
#[test]
fn a_light_right_beside_a_marker_is_not_another_marker() {
    let mut points = MARKERS[..5].to_vec();
    points.push([MARKERS[0][0] + 0.025, MARKERS[0][1], 0.0]);
    let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &points, 5);
    assert_eq!(
        solve(SIZE_M, &photos),
        Err(PhoneError::Markers { found: 5 })
    );
}

#[test]
fn one_of_four_photos_may_miss_a_marker() {
    let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0, 20.0], &MARKERS, 6);
    photos[0].lights.remove(3);
    photos[2].lights.remove(1);
    let fit = solve(SIZE_M, &photos).unwrap();
    assert!(marker_error(&fit) < 1e-3, "{fit:#?}");

    photos.pop();
    let refused = solve(SIZE_M, &photos);
    assert!(
        matches!(refused, Err(PhoneError::Hidden { photo: 0 | 2 })),
        "{refused:?}"
    );
}

#[test]
fn refuses_photos_that_cannot_work() {
    let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 6);
    assert_eq!(solve([0.0, 0.81], &photos), Err(PhoneError::Size));
    assert_eq!(solve([f64::NAN, 0.81], &photos), Err(PhoneError::Size));

    let hidden = PHONE.photos(&[-35.0, 35.0], &MARKERS[..5], 6);
    assert_eq!(
        solve(SIZE_M, &hidden),
        Err(PhoneError::Markers { found: 5 })
    );

    for yaws in [&[][..], &[0.0], &[-4.0, 0.0, 4.0]] {
        let close = PHONE.photos(yaws, &MARKERS, 6);
        assert!(
            matches!(solve(SIZE_M, &close), Err(PhoneError::TooClose { .. })),
            "{yaws:?}"
        );
    }
}

#[test]
fn refuses_a_screen_of_another_shape() {
    // As if the picture were stretched, or the size typed in wrong.
    let photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 6);
    let fit = solve([1.44, 0.95], &photos);
    assert!(fit.is_err(), "{fit:#?}");
}

#[test]
fn refuses_when_the_lights_are_too_uncertain() {
    let phone = Phone {
        light_noise_px: 5.0,
        ..PHONE
    };
    let refused = (0..10)
        .map(|seed| solve(SIZE_M, &phone.photos(&[-12.0, 0.0, 12.0], &MARKERS, seed)))
        .filter(
            |fit| matches!(fit, Err(PhoneError::Uncertain { error_m }) if *error_m > MAX_ERROR_M),
        )
        .count();
    assert!(refused >= 8, "{refused}");
}

#[test]
fn notices_a_marker_that_moved_between_photos() {
    let mut photos = PHONE.photos(&[-35.0, 0.0], &MARKERS, 7);
    let mut moved = MARKERS;
    moved[0][1] -= 0.03;
    photos.extend(PHONE.photos(&[35.0], &moved, 8));
    assert_eq!(solve(SIZE_M, &photos), Err(PhoneError::Hidden { photo: 2 }));
}

#[test]
fn tells_which_side_a_photo_was_taken_from() {
    let sides = [-35.0, 0.0, 35.0];
    for (side, photo) in sides.iter().zip(PHONE.photos(&sides, &MARKERS, 2)) {
        let angle = viewing_angle(SIZE_M, &photo).unwrap();
        assert!((angle - side).abs() < 5.0, "{angle} instead of {side}");
    }
}

#[test]
fn says_which_light_is_which_marker() {
    let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 9);
    photos[1].lights.reverse();
    let fit = solve(SIZE_M, &photos).unwrap();
    for (marker, place) in fit.markers_m.iter().enumerate() {
        let truth = |i: usize| (place - Point3::from(MARKERS[i])).norm();
        let which = (0..6)
            .min_by(|&a, &b| truth(a).total_cmp(&truth(b)))
            .unwrap();
        assert_eq!(fit.lights[0][marker], Some(which));
        assert_eq!(fit.lights[1][marker], Some(5 - which));
    }
}
