use std::f64::consts::TAU;

use nalgebra::{Point3, Rotation3, Vector3};

use super::*;
use crate::pattern::{FrameRect, Picture};
use crate::plane::{fit_homography, project_pinhole};

const WIDTH: u32 = 1000;
const HEIGHT: u32 = 750;
const ASPECT: f64 = 16.0 / 9.0;

const WALL: [f64; 3] = [165.0, 152.0, 140.0];
const HOUSING_COLOR: [f64; 3] = [48.0, 48.0, 52.0];
const LIGHT: [f64; 3] = [252.0, 235.0, 255.0];
const VIOLET: [f64; 3] = [120.0, 62.0, 130.0];

/// Distance between neighboring dots, in screen heights.
const DOT_SPACING: f64 = 0.1;
/// The screen of a 65 inch TV, in meters.
const HEIGHT_M: f64 = 0.81;
/// Radius of a light's white middle, in screen heights. The rim reaches twice as far.
const LIGHT_RADIUS: f64 = 0.006;

/// The six markers above and below a screen, turned different ways, clockwise from the top
/// left. Each is the light's position and the housing's center.
const TOP_AND_BOTTOM: [[(f64, f64); 2]; 6] = [
    [(0.31, -0.055), (0.33, -0.05)],
    [(0.90, -0.075), (0.89, -0.055)],
    [(1.46, -0.045), (1.44, -0.05)],
    [(1.47, 1.055), (1.45, 1.05)],
    [(0.87, 1.045), (0.89, 1.05)],
    [(0.34, 1.055), (0.32, 1.05)],
];

/// What the camera looks at, in screen heights from the screen's top left corner.
struct Scene {
    pattern: Pattern,
    frame: Vec<FrameRect>,
    /// Modules along one side of the QR code, and the seed of its contents.
    code: (usize, u64),
    /// Lights on housings.
    markers: Vec<[(f64, f64); 2]>,
    /// The colors of their middle and their rim.
    light: [[f64; 3]; 2],
    /// White standby lights on dark boxes, which are not markers.
    lamps: Vec<(f64, f64)>,
    /// White spots on the wall and their radii.
    wall_spots: Vec<(f64, f64, f64)>,
    wall: [f64; 3],
}

impl Scene {
    fn new() -> Self {
        let pattern = Pattern::with_code(ASPECT, Picture::Flat);
        Self {
            frame: pattern.frame_rects(),
            pattern,
            code: (29, 7),
            markers: TOP_AND_BOTTOM.to_vec(),
            light: [LIGHT, VIOLET],
            lamps: Vec::new(),
            wall_spots: Vec::new(),
            wall: WALL,
        }
    }

    fn color(&self, x: f64, y: f64) -> [f64; 3] {
        let within = |(cx, cy): (f64, f64), half_w: f64, half_h: f64| {
            (x - cx).abs() <= half_w && (y - cy).abs() <= half_h
        };
        for &[light, housing] in &self.markers {
            let distance = (x - light.0).hypot(y - light.1);
            if distance <= 2.0 * LIGHT_RADIUS {
                return self.spot(distance, HOUSING_COLOR);
            }
            if within(housing, 0.045, 0.035) {
                return HOUSING_COLOR;
            }
        }
        for &lamp in &self.lamps {
            if (x - lamp.0).hypot(y - lamp.1) <= 0.6 * LIGHT_RADIUS {
                return [255.0; 3];
            }
            if within(lamp, 0.04, 0.03) {
                return HOUSING_COLOR;
            }
        }
        if (0.0..=ASPECT).contains(&x) && (0.0..=1.0).contains(&y) {
            return if self.lit(x, y) { [250.0; 3] } else { [6.0; 3] };
        }
        let bezel = 0.012;
        if (-bezel..=ASPECT + bezel).contains(&x) && (-bezel..=1.0 + bezel).contains(&y) {
            return [20.0; 3];
        }
        let on_spot = |&(cx, cy, r): &(f64, f64, f64)| (x - cx).hypot(y - cy) <= r;
        if self.wall_spots.iter().any(on_spot) {
            return [250.0; 3];
        }
        self.wall
    }

    /// A light's color `distance` from its center, fading into `around`.
    fn spot(&self, distance: f64, around: [f64; 3]) -> [f64; 3] {
        let [middle, rim] = self.light;
        if distance <= LIGHT_RADIUS {
            return middle;
        }
        let fade = distance / LIGHT_RADIUS - 1.0;
        std::array::from_fn(|i| rim[i] + fade * (around[i] - rim[i]))
    }

    /// Whether the screen is white at `(x, y)`.
    fn lit(&self, x: f64, y: f64) -> bool {
        let inside = |r: &FrameRect| {
            (r.x..=r.x + r.width).contains(&x) && (r.y..=r.y + r.height).contains(&y)
        };
        if let Some(code) = self.pattern.code_rect().filter(inside) {
            return !self.module(
                (x - code.x) / code.width * (self.code.0 + 8) as f64 - 4.0,
                (y - code.y) / code.height * (self.code.0 + 8) as f64 - 4.0,
            );
        }
        let (cols, rows) = self.pattern.grid();
        let first = self.pattern.dots()[0];
        let nearest = |distance: f64, count: usize| {
            ((distance / DOT_SPACING).round().max(0.0) as usize).min(count - 1)
        };
        let dot = self.pattern.dots()
            [nearest(y - first.v, rows) * cols + nearest(x - first.u * ASPECT, cols)];
        self.frame.iter().any(inside)
            || !dot.covered && (x - dot.u * ASPECT).hypot(y - dot.v) <= dot.radius_h
    }

    /// Whether the QR code is dark at column `x` and row `y`, counted in modules: the three
    /// finder squares and random contents. The four modules around it are the quiet zone.
    fn module(&self, x: f64, y: f64) -> bool {
        let (count, seed) = self.code;
        let (x, y) = (x.floor(), y.floor());
        let last = count as f64 - 1.0;
        if x < 0.0 || y < 0.0 || x > last || y > last {
            return false;
        }
        for (fx, fy) in [(3.0, 3.0), (last - 3.0, 3.0), (3.0, last - 3.0)] {
            let ring = (x - fx).abs().max((y - fy).abs());
            if ring <= 4.0 {
                return ring <= 1.0 || (3.0..4.0).contains(&ring);
            }
        }
        random(seed << 16 | (x as u64) << 8 | y as u64) & 1 == 1
    }

    /// The scene through `homography`, averaged over four samples a pixel, with sensor noise.
    fn photo(&self, homography: &Matrix3<f64>) -> RgbImage {
        let inverse = homography.try_inverse().unwrap();
        RgbImage::from_fn(WIDTH, HEIGHT, |px, py| {
            let mut sum = [0.0; 3];
            for (dx, dy) in [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)] {
                let at = Point2::new(f64::from(px) + dx, f64::from(py) + dy);
                let uv = apply_homography(&inverse, at).unwrap();
                for (s, c) in sum.iter_mut().zip(self.color(uv.x * ASPECT, uv.y)) {
                    *s += c / 4.0;
                }
            }
            let noise = (random(u64::from(py) << 32 | u64::from(px)) % 13) as f64 - 6.0;
            Rgb(sum.map(|c| (c + noise) as u8))
        })
    }
}

/// A number that looks random but is always the same for `seed`.
fn random(seed: u64) -> u64 {
    let mut hash = seed + 1;
    for _ in 0..3 {
        hash = hash.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hash ^= hash >> 29;
    }
    hash
}

/// Maps the pattern to pixels for a phone `yaw` radians to the side of the screen's middle,
/// two screen widths away and held a little crooked.
fn view(yaw: f64) -> Matrix3<f64> {
    let intrinsics = nominal_intrinsics(WIDTH, HEIGHT);
    let turn = Rotation3::from_euler_angles(0.04, yaw, 0.03);
    let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let pixels = corners.map(|(u, v)| {
        let on_screen = Vector3::new((u - 0.5) * ASPECT, v - 0.5, 0.0);
        project_pinhole(
            &intrinsics,
            &(turn * on_screen + Vector3::new(0.0, 0.0, 1.9)),
        )
        .unwrap()
    });
    fit_homography(&corners.map(|(u, v)| Point2::new(u, v)), &pixels).unwrap()
}

fn solve(size_m: [f64; 2], photos: &[Photo]) -> Result<PhoneFit, PhoneError> {
    super::solve(size_m, Picture::Flat, photos)
}

fn find(scene: &Scene, homography: &Matrix3<f64>) -> (Detection, Vec<MarkerLight>) {
    let photo = scene.photo(homography);
    let intrinsics = nominal_intrinsics(WIDTH, HEIGHT);
    let screen = detect(&scene.pattern, &photo, &intrinsics).expect("the screen is in view");
    let lights = find_lights(&photo, &intrinsics, &screen.homography, ASPECT, HEIGHT_M);
    (screen, lights)
}

/// Checks that `lights` are the lights of `markers`, in the same order, to half a pixel.
fn assert_lights(lights: &[MarkerLight], markers: &[[(f64, f64); 2]], view: &Matrix3<f64>) {
    assert_eq!(lights.len(), markers.len(), "{lights:#?}");
    for (light, [(x, y), _]) in lights.iter().zip(markers) {
        let truth = apply_homography(view, Point2::new(x / ASPECT, *y)).unwrap();
        let error = (light.center - truth).norm();
        assert!(error < 0.5, "{light:?} is {error} px off");
        assert!((light.on_screen - Point2::new(*x, *y)).norm() < 0.003);
    }
}

#[test]
fn finds_the_screen_and_the_markers_from_all_three_places() {
    for yaw in [-0.5, 0.0, 0.5] {
        let scene = Scene::new();
        let view = view(yaw);
        let (screen, lights) = find(&scene, &view);
        let quality = screen.quality;
        assert_eq!(quality.matched, scene.pattern.shown_dots(), "{quality:?}");
        assert_eq!(quality.expected, scene.pattern.shown_dots());
        for c in &screen.correspondences {
            assert!(!scene.pattern.dots()[c.index].covered);
            let truth = apply_homography(&view, c.pattern).unwrap();
            let error = (c.pixel - truth).norm();
            assert!(error < 0.15, "dot {} is {error} px off", c.index);
        }
        assert_lights(&lights, &scene.markers, &view);
    }
}

#[test]
fn the_contents_and_size_of_the_code_do_not_matter() {
    let view = view(0.35);
    for code in [(21, 1), (25, 2), (41, 3)] {
        let scene = Scene {
            code,
            markers: Vec::new(),
            ..Scene::new()
        };
        let (screen, lights) = find(&scene, &view);
        assert_eq!(
            screen.quality.matched,
            scene.pattern.shown_dots(),
            "{code:?}"
        );
        assert_eq!(lights, [], "{code:?}");
    }
}

/// More spots stand out from their neighbors in this room than the search tries as corner dots,
/// and they stand out more than the real corner dots do.
#[test]
fn a_room_full_of_bright_spots_does_not_hide_the_screen() {
    let mut scene = Scene::new();
    scene.markers.clear();
    for y in [-0.3, 1.3] {
        scene
            .wall_spots
            .extend((0..12).map(|i| (-0.2 + 0.19 * f64::from(i), y, 0.03)));
    }
    for y in [-0.1, 1.1] {
        scene
            .wall_spots
            .extend((0..22).map(|i| (-0.2 + 0.1 * f64::from(i), y, 0.0135)));
    }
    let (screen, _) = find(&scene, &view(0.0));
    assert_eq!(screen.quality.matched, scene.pattern.shown_dots());
}

/// Specks closer to the corner dots than the next dots are.
#[test]
fn specks_around_the_corner_dots_do_not_hide_the_screen() {
    let mut scene = Scene::new();
    scene.markers.clear();
    let spots = [
        (-0.03, 0.0),
        (0.0, -0.03),
        (-0.03, 0.06),
        (0.06, -0.03),
        (-0.03, -0.03),
    ];
    for (x, y) in [(0.0, 0.0), (ASPECT, 0.0), (0.0, 1.0)] {
        let outward = |v: f64, middle: f64| if v > middle { -1.0 } else { 1.0 };
        let (sx, sy) = (outward(x, ASPECT / 2.0), outward(y, 0.5));
        let around = spots.map(|(dx, dy)| (x + sx * dx, y + sy * dy, 0.006));
        scene.wall_spots.extend(around);
    }
    let (screen, _) = find(&scene, &view(0.0));
    assert_eq!(screen.quality.matched, scene.pattern.shown_dots());
}

/// A light at the very edge of a dark housing, on a wall brighter than half the light.
#[test]
fn finds_markers_on_a_bright_wall() {
    let markers = TOP_AND_BOTTOM.map(|[(x, y), _]| {
        let side = if x < ASPECT / 2.0 { 1.0 } else { -1.0 };
        [(x, y), (x + side * 0.035, y)]
    });
    let scene = Scene {
        markers: markers.to_vec(),
        wall: [205.0, 200.0, 190.0],
        ..Scene::new()
    };
    let view = view(0.2);
    let (_, lights) = find(&scene, &view);
    assert_lights(&lights, &scene.markers, &view);
}

/// A strong infrared filter lets through only a little of the light, and all of it is red.
#[test]
fn finds_faint_red_markers() {
    let scene = Scene {
        light: [[95.0, 48.0, 52.0], [70.0, 48.0, 52.0]],
        // A brighter wall would outshine them.
        wall: [70.0, 65.0, 60.0],
        ..Scene::new()
    };
    for yaw in [-0.5, 0.0, 0.5] {
        let view = view(yaw);
        let (_, lights) = find(&scene, &view);
        assert_lights(&lights, &scene.markers, &view);
    }
}

#[test]
fn finds_markers_on_every_side() {
    let scene = Scene {
        markers: vec![
            [(0.32, -0.05), (0.33, -0.05)],
            [(1.45, -0.055), (1.44, -0.05)],
            [(ASPECT + 0.06, 0.2), (ASPECT + 0.06, 0.21)],
            [(ASPECT + 0.05, 0.75), (ASPECT + 0.06, 0.74)],
            [(0.9, 1.05), (0.9, 1.05)],
            [(-0.06, 0.4), (-0.06, 0.41)],
        ],
        ..Scene::new()
    };
    let view = view(-0.2);
    let (_, lights) = find(&scene, &view);
    assert_lights(&lights, &scene.markers, &view);
}

/// A light on something other than a marker is reported too, but looks different.
#[test]
fn standby_lights_do_not_look_like_markers() {
    let mut scene = Scene::new();
    // A marker on another screen, too far from this one.
    scene.markers.push([(0.6, 1.4), (0.6, 1.4)]);
    scene.lamps = vec![(1.2, -0.06), (-0.08, 0.5)];
    let photos: Vec<Photo> = [-0.5, 0.0, 0.5]
        .into_iter()
        .map(|yaw| read_photo(&scene.pattern, &scene.photo(&view(yaw)), HEIGHT_M).unwrap())
        .collect();
    for photo in &photos {
        assert_eq!(photo.lights.len(), 8, "{:#?}", photo.lights);
    }
    let fit = solve([HEIGHT_M * ASPECT, HEIGHT_M], &photos).unwrap();
    for marker in &fit.markers_m {
        let error = TOP_AND_BOTTOM
            .iter()
            .map(|[(x, y), _]| (marker - Point3::new(x * HEIGHT_M, y * HEIGHT_M, 0.0)).norm())
            .fold(f64::INFINITY, f64::min);
        assert!(error < 0.002, "{marker:?} is {error} m off");
    }
}

/// A dim photo and a bright one, as the phone's exposure makes them.
#[test]
fn the_exposure_does_not_matter() {
    let scene = Scene::new();
    let view = view(0.3);
    let photo = scene.photo(&view);
    let intrinsics = nominal_intrinsics(WIDTH, HEIGHT);
    for exposure in [0.3, 0.6, 1.4] {
        let mut photo = photo.clone();
        for Rgb(pixel) in photo.pixels_mut() {
            *pixel = pixel.map(|c| (f64::from(c) * exposure) as u8);
        }
        let screen = detect(&scene.pattern, &photo, &intrinsics).unwrap();
        let lights = find_lights(&photo, &intrinsics, &screen.homography, ASPECT, HEIGHT_M);
        assert_lights(&lights, &scene.markers, &view);
    }
}

#[test]
fn a_hidden_marker_leaves_the_others() {
    let mut scene = Scene::new();
    scene.markers.remove(1);
    let view = view(0.0);
    let (_, lights) = find(&scene, &view);
    assert_lights(&lights, &scene.markers, &view);
}

#[test]
fn three_photos_give_the_markers_positions() {
    let scene = Scene::new();
    let photos: Vec<Photo> = [-0.5, 0.0, 0.5]
        .into_iter()
        .map(|yaw| read_photo(&scene.pattern, &scene.photo(&view(yaw)), HEIGHT_M).unwrap())
        .collect();
    let height = HEIGHT_M;
    let fit = solve([height * ASPECT, height], &photos).unwrap();
    // The first four in the tracker's order are the left end below the top row, then the top
    // row's ends and its middle.
    for (marker, [(x, y), _]) in fit
        .markers_m
        .iter()
        .zip([5, 0, 2, 1].map(|i| TOP_AND_BOTTOM[i]))
    {
        let truth = Point3::new(x * height, y * height, 0.0);
        let error = (marker - truth).norm();
        assert!(error < 0.002, "{marker:?} is {error} m off");
    }
}

#[test]
fn a_degenerate_view_finds_nothing() {
    let photo = RgbImage::new(64, 48);
    let intrinsics = nominal_intrinsics(64, 48);
    for homography in [
        Matrix3::zeros(),
        Matrix3::from_element(f64::NAN),
        Matrix3::identity() * TAU.powi(300),
    ] {
        assert_eq!(
            find_lights(&photo, &intrinsics, &homography, ASPECT, HEIGHT_M),
            []
        );
    }
}
