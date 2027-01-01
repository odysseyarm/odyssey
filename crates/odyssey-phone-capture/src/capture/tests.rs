use image::imageops::{FilterType, rotate90, rotate180, rotate270};
use nalgebra::{Matrix3, Rotation3, Vector2, Vector3};
use odyssey_autocalib::pattern::{Pattern, Picture};
use odyssey_common::ScreenSurface;

use super::*;

/// A 65 inch TV with three markers above and three below, in meters.
pub(crate) const SIZE_M: [f64; 2] = [1.44, 0.81];
pub(crate) const MARKERS: [[f64; 2]; 6] = [
    [0.27, -0.032],
    [0.73, -0.045],
    [1.16, -0.030],
    [1.14, 0.846],
    [0.70, 0.851],
    [0.30, 0.842],
];

pub(crate) fn screen() -> Screen {
    Screen {
        size_m: SIZE_M,
        pattern: Pattern::with_code(SIZE_M[0] / SIZE_M[1], Picture::Flat),
        whole_picture: true,
    }
}

/// The shape of a picture on a screen with waves, as fine as one that was measured.
pub(crate) fn bent() -> ScreenSurface {
    let (columns, rows) = (37, 21);
    let vertex = |column: u32, row: u32| {
        let x = SIZE_M[0] * f64::from(column) / f64::from(columns - 1);
        let y = SIZE_M[1] * f64::from(row) / f64::from(rows - 1);
        [x, y, 0.005 * (6.0 * x).sin()].map(|v| (v * 1e5).round() / 1e5)
    };
    ScreenSurface {
        columns,
        rows,
        positions_m: (0..rows)
            .flat_map(|row| (0..columns).map(move |column| vertex(column, row)))
            .collect(),
    }
}

pub(crate) fn target() -> Target {
    screen().target()
}

/// A photo of the screen and `markers` from `side` degrees to the right, as the page sends it.
/// The screen enlarges the picture by `zoom` and cuts off the rest.
pub(crate) fn photo_of(side: f64, markers: &[[f64; 2]], zoom: f64) -> Vec<u8> {
    let lights: Vec<_> = markers.iter().map(|&marker| (marker, VIOLET)).collect();
    let image = image_of(side, &lights, zoom, [0.0; 2], 1.0);
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode_image(&image)
        .expect("the photo can be encoded");
    jpeg
}

/// The color of a marker's light around its overexposed middle.
const VIOLET: [f64; 3] = [170.0, 90.0, 190.0];

/// What a camera sees whose picture is shifted by `shift` pixels and `scale` times as big. Each of
/// `lights` is a place on the screen and the color of its rim.
fn image_of(
    side: f64,
    lights: &[([f64; 2], [f64; 3])],
    zoom: f64,
    shift: [f64; 2],
    scale: f64,
) -> RgbImage {
    let (width, height) = (1600, 1200);
    let pattern = screen().pattern;
    let turn = turned(side);
    let focal = 0.72 * f64::from(width) * scale;
    // Takes a point on the screen's plane, in meters from its middle, to pixels.
    let lens = Matrix3::new(
        focal,
        0.0,
        799.5 + shift[0],
        0.0,
        focal,
        599.5 + shift[1],
        0.0,
        0.0,
        1.0,
    );
    let across = turn.matrix().column(0).into_owned();
    let down = turn.matrix().column(1).into_owned();
    let to_pixels = lens * Matrix3::from_columns(&[across, down, Vector3::new(0.0, 0.0, 1.9)]);
    let to_screen = to_pixels.try_inverse().expect("the camera is in front");
    let color = |x: f64, y: f64| -> [f64; 3] {
        let p = to_screen * Vector3::new(x, y, 1.0);
        let p = Vector2::new(p.x / p.z + SIZE_M[0] / 2.0, p.y / p.z + SIZE_M[1] / 2.0);
        for (light, rim) in lights {
            let distance = (p - Vector2::from(*light)).norm();
            if distance < 0.003 {
                return [255.0; 3];
            }
            if distance < 0.006 {
                return *rim;
            }
            if distance < 0.02 {
                return [40.0; 3];
            }
        }
        let [w, h] = SIZE_M;
        if !(0.0..=w).contains(&p.x) || !(0.0..=h).contains(&p.y) {
            return [110.0, 104.0, 98.0];
        }
        let shown = Vector2::new(w, h) / 2.0 + (p - Vector2::new(w, h) / 2.0) / zoom;
        let lit = pattern.dots().iter().any(|dot| {
            !dot.covered && (shown - Vector2::new(dot.u * w, dot.v * h)).norm() <= dot.radius_h * h
        }) || pattern.frame_rects().iter().any(|r| {
            let (x, y) = (shown.x / h, shown.y / h);
            (r.x..=r.x + r.width).contains(&x) && (r.y..=r.y + r.height).contains(&y)
        });
        if lit { [245.0; 3] } else { [8.0; 3] }
    };
    RgbImage::from_fn(width, height, |x, y| {
        let (x, y) = (f64::from(x), f64::from(y));
        let samples = [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)]
            .map(|(dx, dy)| Vector3::from(color(x + dx, y + dy)));
        let mean = samples.iter().sum::<Vector3<f64>>() / 4.0;
        image::Rgb([mean.x, mean.y, mean.z].map(|c| c as u8))
    })
}

/// Takes the screen's frame to that of a camera `side` degrees to the right.
fn turned(side: f64) -> Rotation3<f64> {
    Rotation3::from_euler_angles(0.04, side.to_radians(), 0.02)
}

/// Down for a screen that leans `forward` degrees.
pub(crate) fn leaning(forward: f64) -> Vector3<f64> {
    let (sin, cos) = forward.to_radians().sin_cos();
    Vector3::new(0.0, cos, -sin)
}

/// [`image`] from a phone that feels how it is held, of a screen that leans `forward` degrees.
pub(crate) fn felt(side: f64, forward: f64) -> Taken {
    let down = turned(side) * leaning(forward);
    Taken {
        image: image(side),
        held: Some(Held {
            beta_deg: down.y.asin().to_degrees(),
            gamma_deg: down.x.atan2(down.z).to_degrees(),
        }),
    }
}

pub(crate) fn image(side: f64) -> RgbImage {
    moved_image(side, [0.0; 2], 1.0)
}

/// The middle of [`moved_image`], as a phone that is held upright sees it.
pub(crate) fn upright(scale: f64) -> RgbImage {
    let image = moved_image(0.0, [0.0; 2], scale);
    image::imageops::crop_imm(&image, 275, 0, 1050, 1200).to_image()
}

pub(crate) fn moved_image(side: f64, shift: [f64; 2], scale: f64) -> RgbImage {
    image_of(side, &MARKERS.map(|m| (m, VIOLET)), 1.0, shift, scale)
}

/// `jpeg` at `width` pixels and 600 high.
pub(crate) fn resized(jpeg: &[u8], width: u32) -> Vec<u8> {
    let image = decode(jpeg).unwrap();
    let small = image::imageops::resize(&image, width, 600, FilterType::Triangle);
    let mut jpeg = Vec::new();
    JpegEncoder::new(&mut jpeg).encode_image(&small).unwrap();
    jpeg
}

/// The calibration from three good photos.
pub(crate) fn solve_three() -> Solved {
    let mut capture = Capture::new(screen());
    capture.add(Place::Left, photo(-35.0).into());
    capture.add(Place::Right, photo(35.0).into());
    let (_, solved) = capture.add(Place::Middle, photo(0.0).into());
    solved.expect("three good photos")
}

/// Whether the markers are the same, apart from the last digits, which JSON loses.
pub(crate) fn same_markers(a: &Solved, b: &Solved) -> bool {
    let mut pairs = a.markers_m.iter().zip(&b.markers_m);
    pairs.all(|(a, b)| (a - b).norm() < 1e-12)
}

pub(crate) fn photo(side: f64) -> Vec<u8> {
    photo_of(side, &MARKERS, 1.0)
}

pub(crate) fn assert_near_the_markers(solved: &Solved) {
    for marker in &solved.markers_m {
        let error = MARKERS
            .iter()
            .map(|m| (marker.coords - Vector3::new(m[0], m[1], 0.0)).norm())
            .fold(f64::INFINITY, f64::min);
        assert!(error < 0.002, "{marker:?} is {error} m off");
    }
}

#[test]
fn three_photos_measure_the_screen() {
    let mut capture = Capture::new(screen());
    for (place, side) in [(Place::Left, -35.0), (Place::Middle, 0.0)] {
        let (report, solved) = capture.add(place, photo(side).into());
        assert_eq!(report.problem, None);
        assert!(solved.is_none());
        assert_eq!(capture.progress().result, None);
    }
    let (report, solved) = capture.add(Place::Right, photo(35.0).into());
    assert_eq!(report.problem, None);
    assert_eq!(report.lights.len(), 6);
    let solved = solved.expect("the photos fit together");
    assert_near_the_markers(&solved);
    let (_, middle) = solved.photo.expect("the photo from the middle");
    assert_eq!((middle.place, middle.lights.len()), (Place::Middle, 6));
    let progress = capture.progress();
    let result = progress.result.expect("the photos fit together");
    assert_eq!(result.problem, None);
    assert_eq!(result.chosen, [0, 1, 2, 3, 4, 5]);
    assert_eq!(progress.photos.len(), 3);

    // A bad photo in place of a good one takes the result back.
    let (report, solved) = capture.add(Place::Left, Bytes::from_static(b"not a photo"));
    assert!(report.problem.is_some() && solved.is_none());
    assert_eq!(capture.progress().result, None);
}

#[test]
fn a_bad_picture_among_the_further_ones_is_left_out() {
    let mut capture = Capture::new(screen());
    let mut solved = None;
    for (place, side) in [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ] {
        let more = [
            moved_image(side, [6.0, -4.0], 1.0).into(),
            RgbImage::new(1600, 1200).into(),
        ];
        let (report, result) = capture.add_image(place, image(side).into(), &more, None);
        assert_eq!(report.problem, None);
        let good = capture.photos[place as usize]
            .as_ref()
            .and_then(|p| p.1.as_ref());
        assert_eq!(good.map(|good| good.more.len()), Some(1));
        solved = result;
    }
    assert_near_the_markers(&solved.expect("the photos fit together"));
}

#[test]
fn says_when_it_can_only_assume_that_the_screen_is_straight() {
    let places = [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ];
    let mut capture = Capture::new(screen());
    let mut take = |all: [Taken; 3]| {
        let mut solved = None;
        for ((place, _), taken) in places.into_iter().zip(all) {
            solved = capture.add_image(place, taken, &[], None).1;
        }
        let result = capture.progress().result.unwrap();
        (solved.unwrap(), result.assumes_straight)
    };
    let (solved, assumes_straight) = take(places.map(|(_, side)| felt(side, 7.0)));
    assert!(!assumes_straight);
    assert!(solved.down.unwrap().angle(&leaning(7.0)).to_degrees() < 0.5);

    let (solved, assumes_straight) = take(places.map(|(_, side)| image(side).into()));
    assert!(assumes_straight && solved.down.is_none());
    assert_eq!(solved.calibration().rotation, nalgebra::one());

    // The sensor can't be right if the screen moved between the photos.
    let (solved, assumes_straight) = take([felt(-35.0, 7.0), felt(0.0, -7.0), felt(35.0, 7.0)]);
    assert!(assumes_straight && solved.down.is_none());
}

#[test]
fn says_what_is_wrong_with_a_photo() {
    let mut capture = Capture::new(screen());
    let mut problem = |place, jpeg: &[u8]| {
        capture
            .add(place, jpeg.to_vec().into())
            .0
            .problem
            .unwrap_or_default()
    };
    assert!(problem(Place::Left, &photo(0.0)).contains("farther to the left"));
    assert!(problem(Place::Right, &photo(-30.0)).contains("from the left"));
    assert!(problem(Place::Middle, &photo(30.0)).contains("in front of"));
    let five = photo_of(0.0, &MARKERS[..5], 1.0);
    assert!(problem(Place::Middle, &five).contains("Only 5 marker lights"));

    let mut blank = Vec::new();
    JpegEncoder::new(&mut blank)
        .encode_image(&RgbImage::new(640, 480))
        .expect("the photo can be encoded");
    assert!(problem(Place::Middle, &blank).contains("find the dots"));
}

#[test]
fn a_phone_held_sideways_works_too() {
    let mut capture = Capture::new(screen());
    let mut fit = None;
    for (place, side) in [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ] {
        let upright = decode(&photo(side)).expect("the photo can be read");
        let mut jpeg = Vec::new();
        JpegEncoder::new_with_quality(&mut jpeg, 92)
            .encode_image(&rotate90(&upright))
            .expect("the photo can be encoded");
        let (report, solved) = capture.add(place, jpeg.into());
        assert_eq!(report.problem, None);
        fit = solved;
    }
    assert!(fit.is_some(), "{:?}", capture.progress().result);
}

#[test]
fn notices_a_tv_that_crops_the_picture() {
    let photos = [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ]
    .map(|(place, side)| (place, photo_of(side, &MARKERS, 1.04)));
    let mut capture = Capture::new(screen());
    for (place, jpeg) in &photos {
        capture.add(*place, jpeg.clone().into());
    }
    let problem = capture.progress().result.and_then(|result| result.problem);
    assert_eq!(problem.as_deref(), Some(CROPPED));

    // The size of a projected picture is the picture's own.
    let mut capture = Capture::new(Screen {
        whole_picture: false,
        ..screen()
    });
    let mut solved = None;
    for (place, jpeg) in &photos {
        solved = capture.add(*place, jpeg.clone().into()).1;
    }
    assert!(solved.is_some());
}

#[test]
fn a_person_can_choose_when_another_light_looks_like_a_marker() {
    let mut markers = MARKERS.to_vec();
    // In the row below the screen, between the first and the second marker from the left.
    markers.push([0.45, 0.845]);
    let mut capture = Capture::new(screen());
    for (place, side) in [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ] {
        let jpeg = photo_of(side, &markers, 1.0);
        let (report, solved) = capture.add(place, jpeg.clone().into());
        assert_eq!(report.problem, None);
        assert!(solved.is_none());
        assert_eq!(capture.jpeg(place), Some(jpeg.into()));
    }
    let result = capture.progress().result.expect("three good photos");
    assert!(result.choose);
    assert_eq!(result.problem.as_deref(), Some(CHOOSE));
    assert_eq!((result.choices.len(), result.chosen.len()), (7, 0));

    // The top row comes first, and each row starts at the left.
    let right = [0, 1, 2, 3, 5, 6];
    assert!(capture.choose([0, 1, 2, 3, 5, 7]).is_none());
    assert!(capture.choose([0, 1, 2, 3, 5, 5]).is_none());
    let result = capture.progress().result.expect("still asks");
    assert!(result.choose);
    assert_eq!(result.problem.as_deref(), Some(WRONG_CHOICE));
    let solved = capture.choose(right).expect("these are the markers");
    for marker in &solved.markers_m {
        let near = |m: &[f64; 2]| (marker.coords - Vector3::new(m[0], m[1], 0.0)).norm() < 0.002;
        assert!(MARKERS.iter().any(near), "{marker:?}");
    }
    let result = capture.progress().result.expect("solved");
    assert_eq!((result.problem, result.choose), (None, false));
    assert_eq!(result.chosen, right);

    // A photo that can't be used takes the result back, and the circles with it.
    let picked = |capture: &Capture| {
        capture
            .progress()
            .photos
            .iter()
            .map(|p| p.lights.len())
            .collect::<Vec<_>>()
    };
    assert_eq!(picked(&capture), [6, 6, 6]);
    capture.add(Place::Left, Bytes::from_static(b"not a photo"));
    assert_eq!(capture.progress().result, None);
    assert_eq!(picked(&capture), [0, 7, 7]);
}

#[test]
fn numbers_the_lights_as_on_the_screen_however_the_phone_is_held() {
    let mut markers = MARKERS.to_vec();
    markers.push([0.45, 0.845]);
    let lights: Vec<_> = markers.into_iter().map(|m| (m, VIOLET)).collect();
    for turn in [rotate90, rotate180, rotate270] {
        let mut capture = Capture::new(screen());
        for (place, side) in [
            (Place::Left, -35.0),
            (Place::Middle, 0.0),
            (Place::Right, 35.0),
        ] {
            let image = turn(&image_of(side, &lights, 1.0, [0.0; 2], 1.0));
            capture.add_image(place, image.into(), &[], None);
        }
        let result = capture.progress().result.expect("three good photos");
        assert_eq!((result.choices.len(), result.choose), (7, true));
        // The fifth is not a marker: the second one below the screen.
        let solved = capture.choose([0, 1, 2, 3, 5, 6]);
        assert_near_the_markers(&solved.expect("these are the markers"));
    }
}

/// Three photos with a lamp, and without the first marker in the one from the left.
fn with_a_lamp_for_a_marker(lamp: [f64; 2], color: [f64; 3]) -> Capture {
    let mut capture = Capture::new(screen());
    for (place, side) in [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ] {
        let hidden = usize::from(place == Place::Left);
        let markers = MARKERS.into_iter().skip(hidden).map(|m| (m, VIOLET));
        let lights: Vec<_> = markers.chain([(lamp, color)]).collect();
        let image = image_of(side, &lights, 1.0, [0.0; 2], 1.0);
        let (report, solved) = capture.add_image(place, image.into(), &[], None);
        assert_eq!(report.problem, None);
        assert!(solved.is_none());
    }
    capture
}

#[test]
fn does_not_ask_about_six_lights_that_are_no_use() {
    // Two lights above the screen and four below can't be told apart for tracking.
    let below = with_a_lamp_for_a_marker([0.5, 0.845], VIOLET);
    // A red one can't be a marker when the others are violet.
    let red = with_a_lamp_for_a_marker([0.5, -0.04], [200.0, 40.0, 38.0]);
    for capture in [below, red] {
        let result = capture.progress().result.expect("three good photos");
        assert_eq!((result.choices.len(), result.choose), (6, false));
        let problem = result.problem.expect("a marker is hidden");
        assert!(
            problem.contains("missing in the photo from the left"),
            "{problem}"
        );
    }
}

#[test]
fn names_the_photo_that_misses_a_marker() {
    // Another light in the row above takes the place of the hidden marker.
    let mut capture = with_a_lamp_for_a_marker([0.5, -0.04], VIOLET);
    let result = capture.progress().result.expect("three good photos");
    assert!(result.choose);
    let problem = result.problem.expect("a marker is hidden");
    assert!(problem.contains("in the photo from the left"), "{problem}");
    // There is nothing to choose from, only to say whether these are the markers.
    assert_eq!(result.choices.len(), 6);
    assert_eq!(result.chosen, [0, 1, 2, 3, 4, 5]);
    assert!(capture.choose([0, 1, 2, 3, 4, 5]).is_some());
    assert!(capture.choose([0, 1, 2, 3, 4, 4]).is_none());
    let result = capture.progress().result.expect("three good photos");
    assert!(!result.choose, "the same six again would not help");
}

/// A photo in which the markers are dim, and a lamp. The one that is `hard` to see is on a housing
/// hardly wider than its light, in front of a brighter wall. Also returns where that one is.
fn dim(side: f64, hard: Option<usize>) -> (RgbImage, [f64; 2]) {
    let markers = MARKERS.map(|marker| (marker, VIOLET));
    let clear = image_of(side, &markers, 1.0, [0.0; 2], 1.0);
    let clear = phone::read_photo(&screen().pattern, &clear, SIZE_M[1]).expect("a clear photo");
    let lamp = [&markers[..], &[([0.5, -0.1], [200.0, 190.0, 180.0])]].concat();
    let mut image = image_of(side, &lamp, 1.0, [0.0; 2], 1.0);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        for (i, light) in clear.lights.iter().enumerate() {
            let (dx, dy) = (f64::from(x) - light.center.x, f64::from(y) - light.center.y);
            let distance = dx.hypot(dy);
            let is_hard = hard == Some(i);
            if distance < 2.5 {
                *pixel = image::Rgb([92, 48, 53]);
            } else if distance < 16.0 && !is_hard || is_hard && dx.abs() < 25.0 && dy.abs() < 5.0 {
                *pixel = image::Rgb([30; 3]);
            } else if distance < 30.0 && is_hard {
                *pixel = image::Rgb([106, 92, 97]);
            }
        }
    }
    let at = hard.map_or([0.0; 2], |hard| clear.lights[hard].center.into());
    (image, at)
}

#[test]
fn finds_a_marker_that_hardly_stands_out_where_the_other_photos_show_it() {
    let (left, middle) = (dim(-35.0, None).0, dim(0.0, None).0);
    // One above the screen and one below.
    for hard in [1, 5] {
        let (right, at) = dim(35.0, Some(hard));
        let mut capture = Capture::new(screen());
        let (report, _) = capture.add_image(Place::Right, right.into(), &[], None);
        assert_eq!((report.problem, report.lights.len()), (None, 6));
        let miss = |light: &[f64; 2]| (light[0] - at[0]).hypot(light[1] - at[1]);
        assert!(report.lights.iter().all(|light| miss(light) > 5.0));

        capture.add_image(Place::Left, left.clone().into(), &[], None);
        let solved = capture
            .add_image(Place::Middle, middle.clone().into(), &[], None)
            .1;
        assert_near_the_markers(&solved.expect("the marker is found"));
        let photos = capture.progress().photos;
        assert!(photos.iter().all(|photo| photo.lights.len() == 6));
    }
}

#[test]
fn asks_when_a_light_looks_different_in_one_photo() {
    // From the right, a marker is hidden, and a white glint is almost where it would be.
    let mut right = image(35.0);
    for (x, y, pixel) in right.enumerate_pixels_mut() {
        *pixel = match (f64::from(x) - 805.3).hypot(f64::from(y) - 323.9) {
            ..2.5 => image::Rgb([235, 228, 220]),
            ..16.0 => image::Rgb([40; 3]),
            _ => *pixel,
        };
    }
    let mut capture = Capture::new(screen());
    capture.add_image(Place::Left, image(-35.0).into(), &[], None);
    capture.add_image(Place::Middle, image(0.0).into(), &[], None);
    let (report, solved) = capture.add_image(Place::Right, right.into(), &[], None);
    assert_eq!(report.problem, None);
    assert!(solved.is_none());
    let result = capture.progress().result.expect("three good photos");
    assert!(result.choose);
    assert_eq!(result.chosen.len(), 6);
    let problem = result.problem.expect("a marker may be hidden");
    assert!(problem.contains("in the photo from the right"), "{problem}");
}

#[test]
fn asks_about_the_six_instead_of_for_the_same_photo_again_and_again() {
    // A red lamp can't be a marker when the others are violet.
    let lamp = ([0.5, -0.04], [200.0, 40.0, 38.0]);
    let lights = [&MARKERS.map(|marker| (marker, VIOLET))[..], &[lamp]].concat();
    // Something that looks like a marker, but not from the right.
    let glint = [&*lights, &[([0.45, 0.845], VIOLET)]].concat();
    let mut capture = Capture::new(screen());
    for (place, side) in [(Place::Left, -35.0), (Place::Middle, 0.0)] {
        let image = image_of(side, &glint, 1.0, [0.0; 2], 1.0);
        capture.add_image(place, image.into(), &[], None);
    }
    for _ in 0..2 {
        let image = image_of(35.0, &lights, 1.0, [0.0; 2], 1.0);
        let (report, solved) = capture.add_image(Place::Right, image.into(), &[], None);
        assert_eq!(report.problem, None);
        assert!(solved.is_none());
        let result = capture.progress().result.expect("three good photos");
        assert!(result.choose);
        assert_eq!(result.choices.len(), 7);
        let problem = result.problem.expect("a marker may be hidden");
        assert!(problem.contains("in the photo from the right"), "{problem}");
        assert_eq!(result.chosen.len(), 6);
    }
    let chosen = capture.progress().result.expect("still asks").chosen;
    let solved = capture.choose(chosen.try_into().unwrap());
    assert_near_the_markers(&solved.expect("these are the markers"));
}

/// A phone with a strong infrared filter shows the markers red.
#[test]
fn red_markers_work_too() {
    let mut capture = Capture::new(screen());
    let lights = MARKERS.map(|marker| (marker, [200.0, 40.0, 38.0]));
    let mut solved = None;
    for (place, side) in [
        (Place::Left, -35.0),
        (Place::Middle, 0.0),
        (Place::Right, 35.0),
    ] {
        let image = image_of(side, &lights, 1.0, [0.0; 2], 1.0);
        solved = capture.add_image(place, image.into(), &[], None).1;
    }
    assert!(solved.is_some(), "{:?}", capture.progress().result);
}
