use nalgebra::{Point2, Rotation3};
use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};

use super::*;
use crate::pattern::{Correspondence, Detection, DetectionQuality, EdgeCheck, Pattern};
use crate::phone::MarkerLight;
use crate::phone::held::tests::{leaning, reported};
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

/// How far the screen leans forward and to the right, in degrees.
const LEAN: [f64; 2] = [6.0, -2.0];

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

/// A picture on a screen.
struct Shown {
    picture: Picture,
    /// Where it shows the point `(x, y)` of a flat rectangle of [`SIZE_M`], in meters.
    place: fn(f64, f64) -> [f64; 3],
}

const TV: Shown = Shown {
    picture: Picture::Flat,
    place: |x, y| [x, y, 0.0],
};

/// The top is 2 % narrower than the bottom, and the screen has waves 6 mm high.
const PROJECTOR: Shown = Shown {
    picture: Picture::Projected,
    place: |x, y| {
        let [width, height] = SIZE_M;
        let narrower = 0.02 * (1.0 - y / height);
        let x = width / 2.0 + (x - width / 2.0) * (1.0 - narrower);
        [x, y, 0.006 * (9.0 * x + y).sin()]
    },
};

/// The same, and its lens moves the corners inward by 2 % of the width.
const BARREL: Shown = Shown {
    picture: Picture::Projected,
    place: |x, y| {
        let [width, height] = SIZE_M;
        let corner = Vector2::new(width, height) / 2.0;
        let out = (Vector2::new(x, y) - corner) / corner.norm();
        let moved = out * (out.norm_squared() * -0.02 * width);
        (PROJECTOR.place)(x + moved.x, y + moved.y)
    },
};

fn solve(size_m: [f64; 2], photos: &[Photo]) -> Result<PhoneFit, PhoneError> {
    super::solve(size_m, Picture::Flat, photos)
}

impl Phone {
    /// What a photo from `yaw` degrees to the side shows of a screen and of `points`, which lie
    /// around it in meters. The phone aims a little off and stabilization shifts the image.
    fn photo(&self, yaw: f64, shown: &Shown, points: &[[f64; 3]], rng: &mut StdRng) -> Photo {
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

        let pattern = Pattern::with_code(SIZE_M[0] / SIZE_M[1], shown.picture);
        let correspondences: Vec<Correspondence> = pattern
            .dots()
            .iter()
            .enumerate()
            .filter(|(_, dot)| !dot.covered)
            .map(|(index, dot)| {
                let place = (shown.place)(dot.u * SIZE_M[0], dot.v * SIZE_M[1]);
                let at = pixel(Vector3::from(place), self.dot_noise_px);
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
            held: Some(reported(rotation * leaning(LEAN[0], LEAN[1]), 1.0)),
        }
    }

    fn photos(&self, yaws: &[f64], points: &[[f64; 3]], seed: u64) -> Vec<Photo> {
        self.photos_of(&TV, yaws, points, seed)
    }

    fn photos_of(&self, shown: &Shown, yaws: &[f64], points: &[[f64; 3]], seed: u64) -> Vec<Photo> {
        let mut rng = StdRng::seed_from_u64(seed);
        yaws.iter()
            .map(|&yaw| self.photo(yaw, shown, points, &mut rng))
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
fn a_phone_that_knows_how_it_was_held_shows_how_the_screen_leans() {
    let yaws = [-35.0, 0.0, 35.0];
    let expected = leaning(LEAN[0], LEAN[1]);
    for shown in [&TV, &PROJECTOR] {
        for seed in 0..5 {
            let mut photos = PHONE.photos_of(shown, &yaws, &MARKERS, seed);
            photos[1] = turned(&photos[1]);
            let measure = |photos: &[Photo]| super::solve(SIZE_M, shown.picture, photos).unwrap();
            let fit = measure(&photos);
            let off = fit.down.unwrap().angle(&expected).to_degrees();
            assert!(off < 0.5, "{off}");
            let rotation = fit.calibration().rotation.cast::<f64>();
            assert!((rotation * Vector3::y() - fit.down.unwrap()).norm() < 1e-6);

            // One photo is enough, and without any the screen counts as upright.
            photos[0].held = None;
            photos[1].held = None;
            assert!(measure(&photos).down.is_some());
            photos[2].held = None;
            let fit = measure(&photos);
            assert_eq!(fit.down, None);
            assert_eq!(fit.calibration().rotation, UnitQuaternion::identity());
        }
    }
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

/// A phone's filter decides which color that is, and one marker may be darker than the others.
#[test]
fn markers_have_one_color() {
    let one_color_in = |odd_photos: usize, tint: [f64; 2], other: [f64; 2]| {
        let mut photos = PHONE.photos(&[-35.0, 0.0, 35.0], &MARKERS, 5);
        for (i, photo) in photos.iter_mut().enumerate() {
            for light in &mut photo.lights {
                light.tint = tint;
            }
            if i < odd_photos {
                photo.lights[3].tint = other;
            }
            photo.lights[3].flux -= 6.0 * FLUX_SD;
        }
        let survey = Survey::new(SIZE_M, Picture::Flat, &photos, &[]).unwrap();
        survey.markers().unwrap_err();
        survey.one_color()
    };
    let one_color = |tint, other| one_color_in(3, tint, other);
    let (violet, red) = ([0.2, 0.25], [0.7, -0.05]);
    // Small lights vary from photo to photo.
    assert!(one_color_in(1, [0.02, 0.02], [0.14, 0.10]));
    assert!(one_color(violet, [0.17, 0.21]));
    assert!(one_color(red, [0.6, -0.03]));
    assert!(!one_color(violet, red));
    assert!(!one_color(red, violet));
    assert!(!one_color(violet, [0.0, 0.0]));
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
            |fit| matches!(fit, Err(PhoneError::Uncertain { error_m }) if *error_m > max_error_m(Picture::Flat)),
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

/// How far the markers and nine points of the picture are from where they should be to each other,
/// in meters. Where everything is and how big it is don't matter to a tracker.
fn shape_error(fit: &PhoneFit, shown: &Shown) -> f64 {
    let calibration = fit.calibration().cast::<f64>();
    let mut lengths = Vec::new();
    for (u, v) in [0.1, 0.5, 0.9]
        .into_iter()
        .flat_map(|u| [0.1, 0.5, 0.9].map(|v| (u, v)))
    {
        let measured = calibration.point_at_uv(Point2::new(u, v)).unwrap();
        let true_place = Point3::from((shown.place)(u * SIZE_M[0], v * SIZE_M[1]));
        for marker in &fit.markers_m {
            let distance = |m: &Point3<f64>| (m - marker).norm();
            let true_marker = MARKERS
                .map(Point3::from)
                .into_iter()
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                .unwrap();
            lengths.push((
                (measured - marker).norm(),
                (true_place - true_marker).norm(),
            ));
        }
    }
    let (measured, truth) = lengths
        .iter()
        .fold((0.0, 0.0), |(a, b), (measured, truth)| {
            (a + measured, b + truth)
        });
    let scale = measured / truth;
    lengths
        .iter()
        .map(|(measured, truth)| (measured / scale - truth).abs())
        .fold(0.0, f64::max)
}

#[test]
fn a_crooked_picture_on_a_wavy_screen_is_measured_as_it_is() {
    let mut worst: f64 = 0.0;
    for seed in 0..5 {
        let photos = PHONE.photos_of(&PROJECTOR, &[-35.0, 0.0, 35.0], &MARKERS, seed);
        let fit = super::solve(SIZE_M, Picture::Projected, &photos).unwrap();
        fit.calibration().validate().unwrap();
        worst = worst.max(shape_error(&fit, &PROJECTOR));
        // As a flat rectangle, it either doesn't fit the photos or is far off.
        let flat = super::solve(SIZE_M, Picture::Flat, &photos);
        assert!(
            flat.as_ref()
                .map_or(true, |fit| shape_error(fit, &PROJECTOR) > 0.01),
            "{flat:#?}"
        );
    }
    assert!(worst < 0.004, "{worst} m");
}

/// It is measured with less certainty, but the size that was typed in hardly matters.
#[test]
fn a_projected_picture_can_have_another_size_than_the_one_given() {
    let photos = PHONE.photos_of(&PROJECTOR, &[-35.0, 0.0, 35.0], &MARKERS, 2);
    let fit = super::solve([1.47, 0.80], Picture::Projected, &photos).unwrap();
    let error = shape_error(&fit, &PROJECTOR);
    assert!(error < 0.004, "{error} m");
}

/// Two further photos from the place of each of `yaws`, which come from another seed.
fn more_from(yaws: &[f64], shown: &Shown, seed: u64) -> Vec<(usize, Photo)> {
    let mut rng = StdRng::seed_from_u64(seed + 1000);
    (0..yaws.len())
        .flat_map(|place| [place; 2])
        .map(|place| (place, PHONE.photo(yaws[place], shown, &MARKERS, &mut rng)))
        .collect()
}

#[test]
fn further_photos_from_the_same_places_make_the_shape_more_exact() {
    let yaws = [-35.0, 0.0, 35.0];
    let (mut alone, mut together) = (0.0, 0.0);
    for seed in 0..12 {
        let photos = PHONE.photos_of(&PROJECTOR, &yaws, &MARKERS, seed);
        let fit = super::solve(SIZE_M, Picture::Projected, &photos).unwrap();
        let more = more_from(&yaws, &PROJECTOR, seed);
        let survey = Survey::new(SIZE_M, Picture::Projected, &photos, &more).unwrap();
        let steadier = survey.measure(survey.markers().unwrap()).unwrap();
        // What it says about photos is only about the first ones.
        assert_eq!(steadier.lights, fit.lights);
        alone += shape_error(&fit, &PROJECTOR);
        together += shape_error(&steadier, &PROJECTOR);
    }
    assert!(together < 0.85 * alone, "{together} m, {alone} m without");
}

#[test]
fn a_dot_seen_from_one_place_alone_is_not_measured() {
    let yaws = [-35.0, 0.0, 35.0];
    let mut photos = PHONE.photos_of(&PROJECTOR, &yaws, &MARKERS, 5);
    let mut more = more_from(&yaws, &PROJECTOR, 5);
    let hidden = photos[0].screen.correspondences[7];
    let elsewhere = photos.iter_mut().enumerate().skip(1);
    let more_elsewhere = more.iter_mut().map(|(place, photo)| (*place, photo));
    for (_, photo) in elsewhere.chain(more_elsewhere.filter(|(place, _)| *place != 0)) {
        photo
            .screen
            .correspondences
            .retain(|c| c.index != hidden.index);
    }
    let survey = Survey::new(SIZE_M, Picture::Projected, &photos, &more).unwrap();
    let measured = survey.fit.measured_dots(&survey.cameras);
    assert_eq!(measured.len(), photos[0].screen.correspondences.len() - 1);
    assert!(measured.iter().all(|(uv, _)| *uv != hidden.pattern));
}

/// The same photo from a phone that is turned by a quarter.
fn turned(photo: &Photo) -> Photo {
    let (width, height) = photo.size_px;
    let mut photo = photo.clone();
    let turn = |p: &mut Point2<f64>| *p = Point2::new(f64::from(height - 1) - p.y, p.x);
    for dot in &mut photo.screen.correspondences {
        turn(&mut dot.pixel);
    }
    for light in &mut photo.lights {
        turn(&mut light.center);
    }
    photo.size_px = (height, width);
    photo
}

#[test]
fn a_phone_turned_for_one_of_the_places_measures_as_well() {
    let yaws = [-35.0, 0.0, 35.0];
    for seed in 0..5 {
        let mut photos = PHONE.photos(&yaws, &MARKERS, seed);
        let mut more = more_from(&yaws, &TV, seed);
        photos[1] = turned(&photos[1]);
        for (_, photo) in more.iter_mut().filter(|(place, _)| *place == 1) {
            *photo = turned(photo);
        }
        let survey = Survey::new(SIZE_M, Picture::Flat, &photos, &more).unwrap();
        let fit = survey.measure(survey.markers().unwrap()).unwrap();
        assert!(marker_error(&fit) < 1e-3, "{fit:#?}");
    }
}

/// The phone's lens bends each photo and the projector's bends the picture. Only the second stays
/// the same on the screen when the phone moves.
#[test]
fn a_bent_picture_is_told_from_a_bent_photo() {
    for distortion in [[0.0, 0.0], [-0.15, 0.03], [0.15, -0.03]] {
        let phone = Phone {
            distortion,
            ..PHONE
        };
        for seed in 0..4 {
            let photos = phone.photos_of(&BARREL, &[-35.0, 0.0, 35.0], &MARKERS, seed);
            let fit = super::solve(SIZE_M, Picture::Projected, &photos).unwrap();
            let error = shape_error(&fit, &BARREL);
            assert!(error < 0.002, "{distortion:?}: {error} m");
        }
    }
}
