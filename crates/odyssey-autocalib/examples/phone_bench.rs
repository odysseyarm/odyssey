//! Measures phone calibration on simulated photos of random rooms, screens and phones.
//!
//! ```text
//! cargo run --release -p odyssey-autocalib --example phone_bench -- [set] [count] [hide] [projector] [red] [pictures=3]
//! ```
//!
//! `set` is `tune` or `judge`. The two never share a room, so limits chosen with one can be
//! checked on the other. A number instead runs that one room. Each room gets three photos, from
//! the left, the middle and the right. With `PHONE_BENCH_SAVE` set to a folder, the photos are
//! saved there.
//!
//! `hide` takes one marker out of one photo of each room, which must never give a calibration with
//! another light in its place.
//!
//! `projector` measures projected pictures instead: crooked ones, on screens with waves, from
//! projectors far away and right below the screen.
//!
//! `red` is a phone with a strong infrared filter. It shows the markers fainter, and red instead
//! of violet.
//!
//! `pictures` is how many are taken from each place, one right after the other. The phone's page
//! takes three.
//!
//! Light is simulated in linear units, where white on the screen is 1, and then goes through
//! what a phone does to it: blur, exposure, clipping, noise, sharpening and JPEG compression.
//! A marker's light is a point many times brighter than the screen, so its white middle and
//! violet rim come out of clipping as they do in a real photo.

#![expect(
    clippy::print_stdout,
    reason = "a command-line benchmark whose output is its report"
)]

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};

use image::{Rgb, RgbImage};
use nalgebra::{Matrix3, Point2, Point3, Rotation3, Similarity3, Translation3, Vector2, Vector3};
use odyssey_autocalib::pattern::{EdgeCheck, Pattern, Picture};
use odyssey_autocalib::phone::{
    MarkerLight, PhoneError, PhoneFit, Photo, Survey, max_error_m, read_photo,
};
use odyssey_autocalib::plane::{apply_homography, fit_homography};
use rand::rngs::StdRng;
use rand::{Rng as _, SeedableRng as _};

type Color = Vector3<f64>;

/// A marker's housing in meters.
const HOUSING: [f64; 2] = [0.060, 0.044];
/// A light this far from its true pixel, as a share of the longer side, was not found.
const FOUND_WITHIN: f64 = 0.0015;
/// How far a phone's image center is from the middle of its photos, and how far stabilization
/// moves it in each photo, as shares of the width and one standard deviation. The first is what
/// two Pixel 7 showed (doi.org/10.5194/isprs-archives-XLVIII-G-2025-1669-2025). The second
/// explains how badly one fixed lens fits photos of a Galaxy S8 and an iPhone 12 Pro
/// (arxiv.org/abs/2303.11307).
const OFF_CENTER: f64 = 0.006;
const STABILIZED: f64 = 0.012;
/// How much the focal length changes between photos when the phone focuses again.
const REFOCUSED: f64 = 0.003;

struct Marker {
    light: Point3<f64>,
    housing: Point2<f64>,
    half: [f64; 2],
    /// Its brightness relative to the others.
    gain: f64,
}

/// A small light that is not a marker.
struct Decoy {
    at: Point3<f64>,
    color: Color,
    /// Radius of a dark box around it, zero for none.
    box_radius: f64,
}

struct Patch {
    center: Point2<f64>,
    half: [f64; 2],
    color: Color,
    speckle: f64,
}

/// What keeps a projected picture from being a flat rectangle.
struct Projection {
    lens: Point3<f64>,
    /// Takes meters on the plane that the screen would be without waves to meters in the picture.
    straight: Matrix3<f64>,
    crooked: Matrix3<f64>,
    waves: Vec<Wave>,
}

/// Runs across the screen, a little slanted.
struct Wave {
    height: f64,
    /// Radians for each meter across and down.
    turns: [f64; 2],
    start: f64,
}

impl Projection {
    fn new(rng: &mut StdRng, [w, h]: [f64; 2]) -> Self {
        let short = rng.random_bool(0.3);
        let lens = if short {
            Point3::new(w * rng.random_range(0.4..0.6), h * 1.23, -0.27 * h)
        } else {
            Point3::new(
                w * rng.random_range(0.2..0.8),
                -0.07 * h,
                -w * rng.random_range(1.2..2.0),
            )
        };
        // Each corner is off by up to this share of the width.
        let off = rng.random_range(0.0..0.02) * w;
        let wave = rng.random_range(0.0..0.01);
        let corners = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| Point2::new(x, y));
        let moved = corners.map(|c| {
            c + Vector2::new(rng.random_range(-1.0..1.0), rng.random_range(-1.0..1.0)) * off
        });
        let waves = (0..2)
            .map(|_| Wave {
                height: wave / 2.0_f64.sqrt(),
                turns: [
                    TAU / rng.random_range(0.5..1.0),
                    rng.random_range(-1.0..1.0),
                ],
                start: rng.random_range(0.0..TAU),
            })
            .collect();
        Self {
            lens,
            straight: fit_homography(&moved, &corners).expect("four corners"),
            crooked: fit_homography(&corners, &moved).expect("four corners"),
            waves,
        }
    }

    /// Where the ray from `origin` in `direction` meets the screen.
    fn meet(&self, origin: Point3<f64>, direction: Vector3<f64>) -> Point3<f64> {
        let mut p = origin;
        for _ in 0..12 {
            let z: f64 = self
                .waves
                .iter()
                .map(|w| w.height * (w.start + w.turns[0] * p.x + w.turns[1] * p.y).sin())
                .sum();
            p = origin + direction * ((z - origin.z) / direction.z);
        }
        p
    }

    /// What the picture shows at `p` on the screen, in meters of the picture.
    fn shown_at(&self, p: Point3<f64>) -> Point2<f64> {
        let ray = p - self.lens;
        let q = self.lens + ray * (-self.lens.z / ray.z);
        apply_homography(&self.straight, q.xy()).expect("the picture is finite")
    }

    /// Where the screen shows `shown`, in meters of the picture.
    fn place_of(&self, shown: Point2<f64>) -> Point3<f64> {
        let q = apply_homography(&self.crooked, shown).expect("the picture is finite");
        self.meet(self.lens, q.coords.push(0.0) - self.lens.coords)
    }
}

struct Room {
    size: [f64; 2],
    projection: Option<Projection>,
    pattern: Pattern,
    code: (usize, u64),
    markers: Vec<Marker>,
    /// Radiance times area of a marker's light, as the phone's sensor sees it.
    light: Color,
    housing: Color,
    bezel: (f64, Color),
    black: f64,
    wall: Color,
    wall_z: f64,
    patches: Vec<Patch>,
    lamps: Vec<(Point2<f64>, f64, Color)>,
    decoys: Vec<Decoy>,
    seed: u64,
}

struct Phone {
    size: (u32, u32),
    focal: f64,
    /// How far the image center always is from the middle, as a share of the width.
    off_center: Vector2<f64>,
    distortion: [f64; 2],
    blur: f64,
    glow: f64,
    stops: f64,
    noise: f64,
    sharpen: f64,
    quality: f64,
}

/// How the phone is held for a photo.
#[derive(Clone, Copy)]
struct Held {
    rotation: Rotation3<f64>,
    translation: Vector3<f64>,
    /// How far stabilization moves the image, as a share of the width.
    shift: Vector2<f64>,
    focal: f64,
}

impl Held {
    /// The same a moment later. The hand moves a little and stabilization with it.
    fn later(&self, rng: &mut StdRng) -> Self {
        let mut wobble = |size: f64| rng.random_range(-size..size);
        let turn = Rotation3::from_euler_angles(wobble(0.005), wobble(0.005), wobble(0.005));
        let step = Vector3::new(wobble(0.005), wobble(0.005), wobble(0.005));
        Self {
            rotation: turn * self.rotation,
            translation: self.translation + step,
            // Half of it stays, so that the standard deviation does too.
            shift: self.shift * 0.5 + normal(rng) * STABILIZED * 0.75_f64.sqrt(),
            focal: self.focal,
        }
    }
}

struct Shot {
    photo: RgbImage,
    lights: Vec<Point2<f64>>,
}

/// Two numbers around zero with a standard deviation of about one.
fn normal(rng: &mut StdRng) -> Vector2<f64> {
    Vector2::from_fn(|_, _| (0..12).map(|_| rng.random_range(-0.5..0.5)).sum())
}

fn log_range(rng: &mut StdRng, low: f64, high: f64) -> f64 {
    rng.random_range(low.ln()..high.ln()).exp()
}

fn gray(rng: &mut StdRng, level: f64) -> Color {
    Color::from_fn(|_, _| level * rng.random_range(0.8..1.2))
}

/// A number between 0 and 1 that looks random but is always the same for the same cell.
fn cell(seed: u64, x: f64, y: f64) -> f64 {
    let mut hash = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    for _ in 0..2 {
        hash = (hash ^ (hash >> 31)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    }
    ((hash ^ (hash >> 32)) & 0xFFFF_FFFF) as f64 / 4_294_967_296.0
}

impl Room {
    fn new(rng: &mut StdRng, picture: Picture, red: bool) -> Self {
        let projected = picture == Picture::Projected;
        let aspect =
            [16.0 / 9.0, 16.0 / 9.0, 16.0 / 9.0, 16.0 / 10.0, 21.0 / 9.0][rng.random_range(0..5)];
        let (least, most) = if projected {
            (70.0, 150.0)
        } else {
            (24.0, 100.0)
        };
        let diagonal = log_range(rng, least, most) * 0.0254;
        let height = diagonal / f64::hypot(aspect, 1.0);
        let size = [height * aspect, height];
        // A projector's screen has a black border.
        let bezel = if projected {
            0.08
        } else {
            rng.random_range(0.004..0.025)
        };
        let bezel_level = [0.02, 0.03, 0.3][rng.random_range(0..3)];
        // Rooms from nearly dark to a sunny living room.
        let ambient = log_range(rng, 0.004, if projected { 0.1 } else { 0.8 });
        let wall = gray(rng, 1.0) * ambient * rng.random_range(0.15..0.9);

        let mut markers = Vec::new();
        let sides = rng.random_bool(0.3);
        let places: [(usize, f64); 6] = if sides {
            [(0, 0.2), (0, 0.55), (0, 0.85), (1, 0.3), (2, 0.6), (3, 0.5)]
        } else {
            [(0, 0.2), (0, 0.5), (0, 0.8), (2, 0.2), (2, 0.5), (2, 0.8)]
        };
        for (side, along) in places {
            let along = along + rng.random_range(-0.05..0.05);
            let turned = rng.random_bool(0.5);
            let half = if turned {
                [HOUSING[1] / 2.0, HOUSING[0] / 2.0]
            } else {
                [HOUSING[0] / 2.0, HOUSING[1] / 2.0]
            };
            let gap = bezel + rng.random_range(-0.003..0.01);
            let housing = match side {
                0 => Point2::new(along * size[0], -gap - half[1]),
                1 => Point2::new(size[0] + gap + half[0], along * size[1]),
                2 => Point2::new(along * size[0], size[1] + gap + half[1]),
                _ => Point2::new(-gap - half[0], along * size[1]),
            };
            let offset = [0.55, 0.45].map(|o| o * if rng.random_bool(0.5) { 1.0 } else { -1.0 });
            markers.push(Marker {
                light: Point3::new(
                    housing.x + offset[0] * half[0],
                    housing.y + offset[1] * half[1],
                    rng.random_range(-0.012..0.008),
                ),
                housing,
                half,
                gain: rng.random_range(0.75..1.33),
            });
        }
        // How strongly the phone's filter lets near infrared through differs a lot. What does
        // get through looks violet, pink or almost white.
        let strength = log_range(rng, 1.5, 150.0);
        let filter = if red {
            Color::new(1.0, 0.2, 0.1) / 5.0
        } else {
            Color::repeat(1.0)
        };
        let light = Color::new(
            rng.random_range(0.75..1.1),
            rng.random_range(0.15..0.85),
            rng.random_range(0.9..1.15),
        )
        .component_mul(&filter)
            * strength
            * std::f64::consts::PI
            * 0.002_f64.powi(2);

        let around = |rng: &mut StdRng, reach: f64| {
            Point2::new(
                rng.random_range(-reach * size[0]..(1.0 + reach) * size[0]),
                rng.random_range(-reach * size[1] * 1.5..(1.0 + reach * 1.5) * size[1]),
            )
        };
        let patches = (0..rng.random_range(0..14))
            .map(|_| Patch {
                center: around(rng, 0.6),
                half: [log_range(rng, 0.02, 0.4), log_range(rng, 0.02, 0.4)],
                color: {
                    let level = ambient * log_range(rng, 0.02, 0.9);
                    Color::from_fn(|_, _| level * rng.random_range(0.4..1.6))
                },
                speckle: if rng.random_bool(0.3) {
                    rng.random_range(0.003..0.02)
                } else {
                    0.0
                },
            })
            .collect();
        let lamps = (0..rng.random_range(0..3))
            .map(|_| {
                let color = gray(rng, 1.0).component_mul(&Color::new(1.0, 0.85, 0.65))
                    * log_range(rng, 1.0, 20.0);
                (around(rng, 0.7), log_range(rng, 0.01, 0.08), color)
            })
            .collect();
        let decoys = (0..rng.random_range(0..5))
            .map(|_| {
                let hue = [
                    Color::new(1.0, 1.0, 1.0),
                    Color::new(1.0, 0.1, 0.05),
                    Color::new(0.1, 0.3, 1.0),
                    Color::new(0.1, 1.0, 0.2),
                    Color::new(1.0, 0.7, 0.3),
                ][rng.random_range(0..5)];
                // Standby lights and reflections beside the screen, some on the bezel.
                let at = around(rng, 0.12);
                let on_plane = rng.random_bool(0.3);
                Decoy {
                    at: Point3::new(
                        at.x,
                        at.y,
                        if on_plane {
                            0.0
                        } else {
                            rng.random_range(-0.2..0.4)
                        },
                    ),
                    color: hue
                        * log_range(rng, 0.3, 40.0)
                        * std::f64::consts::PI
                        * 0.002_f64.powi(2),
                    box_radius: if rng.random_bool(0.5) {
                        rng.random_range(0.01..0.04)
                    } else {
                        0.0
                    },
                }
            })
            .collect();
        Self {
            size,
            projection: projected.then(|| Projection::new(rng, size)),
            pattern: Pattern::with_code(aspect, picture),
            code: ([41, 45, 49, 53][rng.random_range(0..4)], rng.random()),
            markers,
            light,
            housing: gray(rng, 1.0) * ambient * rng.random_range(0.02..0.09),
            bezel: (bezel, gray(rng, 1.0) * ambient * bezel_level),
            // A projector's screen is white, so the room's light makes black gray.
            black: rng.random_range(0.0002..0.002) + if projected { 0.8 } else { 0.02 } * ambient,
            wall,
            wall_z: rng.random_range(0.03..0.8),
            patches,
            lamps,
            decoys,
            seed: rng.random(),
        }
    }

    /// Radiance along the ray from `origin` in `direction`, without the marker lights.
    fn radiance(&self, origin: Point3<f64>, direction: Vector3<f64>) -> Color {
        let at = |z: f64| {
            let p = origin + direction * ((z - origin.z) / direction.z);
            Point2::new(p.x, p.y)
        };
        let inside = |p: Point2<f64>, c: Point2<f64>, half: [f64; 2]| {
            (p.x - c.x).abs() <= half[0] && (p.y - c.y).abs() <= half[1]
        };
        for marker in &self.markers {
            if inside(at(marker.light.z), marker.housing, marker.half) {
                return self.housing;
            }
        }
        for decoy in self.decoys.iter().filter(|d| d.box_radius > 0.0) {
            if (at(decoy.at.z) - decoy.at.xy()).norm() <= decoy.box_radius {
                return self.housing;
            }
        }
        let (p, shown) = match &self.projection {
            Some(projection) => {
                let p = projection.meet(origin, direction);
                (p.xy(), projection.shown_at(p))
            }
            None => (at(0.0), at(0.0)),
        };
        let [w, h] = self.size;
        if (0.0..=w).contains(&shown.x) && (0.0..=h).contains(&shown.y) {
            let lit = self.lit(shown.x / h, shown.y / h);
            return Color::repeat(self.black + if lit { 1.0 } else { 0.0 });
        }
        let edge = self.bezel.0;
        if (-edge..=w + edge).contains(&p.x) && (-edge..=h + edge).contains(&p.y) {
            return self.bezel.1;
        }
        let p = at(self.wall_z);
        for (center, radius, color) in &self.lamps {
            if (p - center).norm() <= *radius {
                return *color;
            }
        }
        for patch in &self.patches {
            if inside(p, patch.center, patch.half) {
                if patch.speckle > 0.0 {
                    let speckle = cell(
                        self.seed,
                        (p.x / patch.speckle).floor(),
                        (p.y / patch.speckle).floor(),
                    );
                    return patch.color * (0.1 + 3.0 * speckle.powi(6));
                }
                return patch.color;
            }
        }
        let grain = cell(self.seed, (p.x / 0.004).floor(), (p.y / 0.004).floor());
        self.wall * (0.9 + 0.2 * grain)
    }

    /// Where the picture shows `(u, v)`.
    fn place_of(&self, u: f64, v: f64) -> Point3<f64> {
        let shown = Point2::new(u * self.size[0], v * self.size[1]);
        match &self.projection {
            Some(projection) => projection.place_of(shown),
            None => shown.coords.push(0.0).into(),
        }
    }

    /// Whether the screen is white at `(x, y)`, in screen heights.
    fn lit(&self, x: f64, y: f64) -> bool {
        let pattern = &self.pattern;
        let code = pattern.code_rect().expect("the pattern has a code");
        let (u, v) = ((x - code.x) / code.width, (y - code.y) / code.height);
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            let count = self.code.0 as f64;
            let (c, r) = (
                (u * (count + 8.0) - 4.0).floor(),
                (v * (count + 8.0) - 4.0).floor(),
            );
            let last = count - 1.0;
            if c < 0.0 || r < 0.0 || c > last || r > last {
                return true;
            }
            for (fc, fr) in [(3.0, 3.0), (last - 3.0, 3.0), (3.0, last - 3.0)] {
                let ring = (c - fc).abs().max((r - fr).abs());
                if ring <= 4.0 {
                    return ring > 1.0 && !(3.0..4.0).contains(&ring);
                }
            }
            return cell(self.code.1, c, r) < 0.5;
        }
        let (cols, rows) = pattern.grid();
        let first = pattern.dots()[0];
        let aspect = pattern.aspect();
        let last = pattern.dots()[cols * rows - 1];
        let nearest = |at: f64, first: f64, last: f64, count: usize| {
            let share = (at - first) / (last - first);
            ((share * (count - 1) as f64).round().max(0.0) as usize).min(count - 1)
        };
        let row = nearest(y, first.v, last.v, rows);
        let col = nearest(x / aspect, first.u, last.u, cols);
        let dot = pattern.dots()[row * cols + col];
        if !dot.covered && (x - dot.u * aspect).hypot(y - dot.v) <= dot.radius_h {
            return true;
        }
        let border = 0.02;
        if x > border && y > border && x < aspect - border && y < 1.0 - border {
            return false;
        }
        pattern
            .frame_rects()
            .iter()
            .any(|r| (r.x..=r.x + r.width).contains(&x) && (r.y..=r.y + r.height).contains(&y))
    }
}

impl Phone {
    fn new(rng: &mut StdRng) -> Self {
        let long = [1600, 2016, 2400][rng.random_range(0..3)];
        let short = long * 3 / 4;
        let size = if rng.random_bool(0.75) {
            (long, short)
        } else {
            (short, long)
        };
        let scale = f64::from(long) / 2016.0;
        Self {
            size,
            focal: rng.random_range(0.64..0.84) * f64::from(long),
            off_center: normal(rng) * OFF_CENTER,
            distortion: [rng.random_range(-0.03..0.03), rng.random_range(-0.03..0.03)],
            blur: rng.random_range(0.45..1.6) * scale,
            glow: log_range(rng, 0.002, 0.04),
            stops: rng.random_range(-1.2..1.0),
            noise: log_range(rng, 0.002, 0.02),
            sharpen: rng.random_range(0.0..0.8),
            quality: rng.random_range(60.0..96.0),
        }
    }

    fn hold(&self, room: &Room, yaw: f64, rng: &mut StdRng) -> Held {
        let (width, height) = self.size;
        let mut wobble = |size: f64| rng.random_range(-size..size);
        let turn = Rotation3::from_euler_angles(wobble(0.2), yaw, 0.0);
        // Far enough back for the screen and its markers to fit the photo.
        let fill = 0.72 + wobble(0.12);
        let distance = self.focal
            * ((room.size[0] * yaw.cos() + 0.2) / f64::from(width))
                .max((room.size[1] + 0.2) / f64::from(height))
            / fill
            + room.size[0] / 2.0 * yaw.sin().abs();
        let roll = Rotation3::from_euler_angles(wobble(0.03), wobble(0.03), wobble(0.09));
        Held {
            rotation: roll * turn,
            translation: Vector3::new(0.0, 0.0, distance),
            shift: normal(rng) * STABILIZED,
            focal: self.focal * (1.0 + normal(rng).x * REFOCUSED),
        }
    }

    fn shoot(&self, room: &Room, held: &Held, rng: &mut StdRng) -> Shot {
        let Held {
            rotation,
            translation,
            shift,
            focal,
        } = *held;
        let (width, height) = self.size;
        let (w, h) = (width as usize, height as usize);
        let middle = Point3::new(room.size[0] / 2.0, room.size[1] / 2.0, 0.0);
        let center = Vector2::new(f64::from(width) / 2.0, f64::from(height) / 2.0)
            + (self.off_center + shift) * f64::from(width);
        let back = rotation.inverse();
        let camera = middle - back * translation;
        let [k1, k2] = self.distortion;

        let mut light = vec![Color::zeros(); w * h];
        for y in 0..h {
            for x in 0..w {
                let mut sum = Color::zeros();
                for (dx, dy) in [(0.25, 0.1), (-0.1, 0.25), (-0.25, -0.1), (0.1, -0.25)] {
                    let d = (Vector2::new(x as f64 + dx, y as f64 + dy) - center) / focal;
                    let mut n = d;
                    for _ in 0..3 {
                        let r2 = n.norm_squared();
                        n = d / (1.0 + k1 * r2 + k2 * r2 * r2);
                    }
                    sum += room.radiance(camera, back * n.push(1.0));
                }
                light[y * w + x] = sum / 4.0;
            }
        }

        let project = |p: Point3<f64>| {
            let p = rotation * (p - middle) + translation;
            let n = p.xy() / p.z;
            let r2 = n.norm_squared();
            let pixel = n * (1.0 + k1 * r2 + k2 * r2 * r2) * focal + center;
            (Point2::from(pixel), (focal / p.z).powi(2))
        };
        // Lights are smaller than a pixel, so they are added as points and blurred with the rest.
        let mut add = |p: Point3<f64>, power: Color| {
            let (pixel, area) = project(p);
            let (x, y) = (pixel.x.floor(), pixel.y.floor());
            let (fx, fy) = (pixel.x - x, pixel.y - y);
            for (dx, dy, share) in [
                (0.0, 0.0, (1.0 - fx) * (1.0 - fy)),
                (1.0, 0.0, fx * (1.0 - fy)),
                (0.0, 1.0, (1.0 - fx) * fy),
                (1.0, 1.0, fx * fy),
            ] {
                let (x, y) = (x + dx, y + dy);
                if x >= 0.0 && y >= 0.0 && x < w as f64 && y < h as f64 {
                    light[y as usize * w + x as usize] += power * area * share;
                }
            }
            pixel
        };
        for decoy in &room.decoys {
            add(decoy.at, decoy.color);
        }
        let lights = room
            .markers
            .iter()
            .map(|m| add(m.light, room.light * m.gain))
            .collect();
        Shot {
            photo: self.develop(&light, w, h, rng),
            lights,
        }
    }

    /// What the phone makes of the light on its sensor.
    fn develop(&self, light: &[Color], w: usize, h: usize, rng: &mut StdRng) -> RgbImage {
        let sharp = blurred(light, w, h, self.blur);
        let glow = blurred(light, w, h, 14.0 * w.max(h) as f64 / 2016.0);
        let mut image: Vec<Color> = sharp
            .iter()
            .zip(&glow)
            .map(|(s, g)| s * (1.0 - self.glow) + g * self.glow)
            .collect();
        // Auto exposure, off by a random amount. The screen's white never ends up below middle
        // gray, because people don't take such photos.
        let mean = image
            .iter()
            .map(|c| c.map(|v| v.min(1.5)).mean())
            .sum::<f64>()
            / image.len() as f64;
        let exposure = (0.2 / mean * self.stops.exp2()).clamp(0.45, 40.0);
        for c in &mut image {
            *c = c.map(|v| {
                let v = v * exposure;
                let spread = self.noise * (0.1 + v.min(1.0)).sqrt();
                let noise =
                    spread * (0..4).map(|_| rng.random_range(-1.0..1.0)).sum::<f64>() * 0.866;
                (v + noise).clamp(0.0, 1.0).powf(1.0 / 2.2)
            });
        }
        if self.sharpen > 0.0 {
            let soft = blurred(&image, w, h, 1.2);
            for (c, s) in image.iter_mut().zip(&soft) {
                *c = (*c * (1.0 + self.sharpen) - s * self.sharpen).map(|v| v.clamp(0.0, 1.0));
            }
        }
        compress(&mut image, w, h, self.quality);
        RgbImage::from_fn(w as u32, h as u32, |x, y| {
            let c = image[y as usize * w + x as usize];
            Rgb([c.x, c.y, c.z].map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8))
        })
    }
}

/// Three box blurs each way, close to a Gaussian of `sigma` pixels.
fn blurred(image: &[Color], w: usize, h: usize, sigma: f64) -> Vec<Color> {
    let mut out = image.to_vec();
    if sigma < 3.0 {
        let reach = (3.0 * sigma).ceil() as i64;
        let kernel: Vec<f64> = (-reach..=reach)
            .map(|i| (-0.5 * (i as f64 / sigma).powi(2)).exp())
            .collect();
        let total: f64 = kernel.iter().sum();
        for vertical in [false, true] {
            let from = out.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut sum = Color::zeros();
                    for (i, k) in kernel.iter().enumerate() {
                        let shift = i as i64 - reach;
                        let (sx, sy) = if vertical {
                            (x, (y as i64 + shift).clamp(0, h as i64 - 1) as usize)
                        } else {
                            ((x as i64 + shift).clamp(0, w as i64 - 1) as usize, y)
                        };
                        sum += from[sy * w + sx] * (k / total);
                    }
                    out[y * w + x] = sum;
                }
            }
        }
        return out;
    }
    let half = sigma.round() as usize;
    for _ in 0..3 {
        for vertical in [false, true] {
            let (lines, length) = if vertical { (w, h) } else { (h, w) };
            let index = |line: usize, i: usize| if vertical { i * w + line } else { line * w + i };
            for line in 0..lines {
                let mut sums = vec![Color::zeros(); length + 1];
                for i in 0..length {
                    sums[i + 1] = sums[i] + out[index(line, i)];
                }
                for i in 0..length {
                    let (a, b) = (i.saturating_sub(half), (i + half + 1).min(length));
                    out[index(line, i)] = (sums[b] - sums[a]) / (b - a) as f64;
                }
            }
        }
    }
    out
}

/// The loss of JPEG compression: rounded 8 by 8 cosine blocks, with color at half resolution.
fn compress(image: &mut [Color], w: usize, h: usize, quality: f64) {
    let scale = (if quality < 50.0 {
        50.0 / quality
    } else {
        2.0 - quality / 50.0
    })
    .max(0.02);
    let to_ycc = |c: &Color| {
        let y = 0.299 * c.x + 0.587 * c.y + 0.114 * c.z;
        [y, 0.564 * (c.z - y), 0.713 * (c.x - y)]
    };
    let mut planes: [Vec<f64>; 3] =
        std::array::from_fn(|i| image.iter().map(|c| to_ycc(c)[i]).collect());
    for plane in planes.iter_mut().skip(1) {
        for y in (0..h).step_by(2) {
            for x in (0..w).step_by(2) {
                let cells = [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)]
                    .map(|(x, y)| y.min(h - 1) * w + x.min(w - 1));
                let mean = cells.iter().map(|&i| plane[i]).sum::<f64>() / 4.0;
                for i in cells {
                    plane[i] = mean;
                }
            }
        }
    }
    let basis: [[f64; 8]; 8] = std::array::from_fn(|k| {
        std::array::from_fn(|n| {
            let norm = if k == 0 { 0.125_f64.sqrt() } else { 0.5 };
            norm * (TAU / 32.0 * (2 * n + 1) as f64 * k as f64).cos()
        })
    });
    for (p, plane) in planes.iter_mut().enumerate() {
        // Color covers twice the area per coefficient.
        let (stretch, base) = if p == 0 { (1, 14.0) } else { (2, 18.0) };
        for by in (0..h.saturating_sub(8 * stretch - 1)).step_by(8 * stretch) {
            for bx in (0..w.saturating_sub(8 * stretch - 1)).step_by(8 * stretch) {
                let at = |i: usize, j: usize| (by + j * stretch) * w + bx + i * stretch;
                let mut block = [[0.0; 8]; 8];
                for (v, row) in block.iter_mut().enumerate() {
                    for (u, c) in row.iter_mut().enumerate() {
                        for j in 0..8 {
                            for i in 0..8 {
                                *c += basis[u][i] * basis[v][j] * plane[at(i, j)];
                            }
                        }
                        let step = scale * (base + 11.0 * (u + v) as f64) / 255.0;
                        *c = (*c / step).round() * step;
                    }
                }
                for j in 0..8 {
                    for i in 0..8 {
                        let mut value = 0.0;
                        for (v, row) in block.iter().enumerate() {
                            for (u, c) in row.iter().enumerate() {
                                value += basis[u][i] * basis[v][j] * c;
                            }
                        }
                        for dy in 0..stretch {
                            for dx in 0..stretch {
                                plane[at(i, j) + dy * w + dx] = value;
                            }
                        }
                    }
                }
            }
        }
    }
    for (i, c) in image.iter_mut().enumerate() {
        let [y, cb, cr] = [planes[0][i], planes[1][i], planes[2][i]];
        let (red, blue) = (y + cr / 0.713, y + cb / 0.564);
        *c = Color::new(red, (y - 0.299 * red - 0.114 * blue) / 0.587, blue)
            .map(|v| v.clamp(0.0, 1.0));
    }
}

#[derive(Default)]
struct Tally {
    photos: usize,
    screens: usize,
    dots: Vec<f64>,
    /// Photos whose border looks cut off. None is.
    cropped: usize,
    lights: usize,
    lights_found: usize,
    extra: usize,
    light_errors: Vec<f64>,
    solved: usize,
    wrong: usize,
    marker_errors: Vec<f64>,
    /// How far off a perfect tracker aims with the calibrations, in meters: in the middle of
    /// the picture, at the QR code's edge, at the outer dots and at the picture's edge.
    aim_errors: [Vec<f64>; 4],
    /// The worst marker's error in units of what the solver expected.
    against_expected: Vec<f64>,
    refused: Vec<String>,
    /// Refused calibrations that work once a person picks the markers.
    picked: usize,
    notes: Vec<String>,
}

/// How the photos of a set are taken.
#[derive(Clone, Copy)]
struct Task {
    /// Whether one marker is hidden in one of the places.
    hide: bool,
    picture: Picture,
    /// Whether the phone shows infrared light faint and red.
    red: bool,
    /// Pictures from each place.
    pictures: u64,
}

fn run_room(seed: u64, task: Task, tally: &mut Tally) {
    let Task {
        hide, picture, red, ..
    } = task;
    let mut rng = StdRng::seed_from_u64(seed);
    let room = Room::new(&mut rng, picture, red);
    let phone = Phone::new(&mut rng);
    let side = rng.random_range(0.35..0.75);
    let mut photos: Vec<Photo> = Vec::new();
    let mut images: Vec<RgbImage> = Vec::new();
    let mut more: Vec<(usize, Photo)> = Vec::new();
    let mut middle_lights = Vec::new();
    for (shot_number, yaw) in [-side, 0.0, side].into_iter().enumerate() {
        let yaw = yaw + rng.random_range(-0.08..0.08);
        let held = phone.hold(&room, yaw, &mut rng);
        let shot = phone.shoot(&room, &held, &mut rng);
        tally.photos += 1;
        if let Ok(folder) = std::env::var("PHONE_BENCH_SAVE") {
            let (w, h) = shot.photo.dimensions();
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            ppm.extend_from_slice(shot.photo.as_raw());
            std::fs::write(format!("{folder}/{seed}_{shot_number}.ppm"), ppm).expect("save");
            let [width, height] = room.size;
            std::fs::write(
                format!("{folder}/{seed}.txt"),
                format!("{width} {height}\n"),
            )
            .expect("save");
        }
        let mut photo = match read_photo(&room.pattern, &shot.photo, room.size[1]) {
            Ok(photo) => photo,
            Err(why) => {
                tally
                    .notes
                    .push(format!("{seed} yaw {yaw:.2}: no screen, {why}"));
                continue;
            }
        };
        let near = FOUND_WITHIN * f64::from(phone.size.0.max(phone.size.1));
        let hide = |photo: &mut Photo, shot: &Shot| {
            if hide && shot_number as u64 == seed % 3 {
                let hidden = shot.lights[(seed / 3 % 6) as usize];
                let is_other = |l: &MarkerLight| (l.center - hidden).norm() > 4.0 * near;
                photo.lights.retain(is_other);
            }
        };
        hide(&mut photo, &shot);
        // The first photo is the same however many follow it.
        let mut then = StdRng::seed_from_u64(seed ^ ((shot_number as u64 + 1) << 32));
        let mut held = held;
        for _ in 1..task.pictures {
            held = held.later(&mut then);
            let shot = phone.shoot(&room, &held, &mut then);
            if let Ok(mut photo) = read_photo(&room.pattern, &shot.photo, room.size[1]) {
                hide(&mut photo, &shot);
                more.push((shot_number, photo));
            }
        }
        tally.screens += 1;
        tally.cropped += usize::from(matches!(photo.edges, EdgeCheck::Cropped { .. }));
        tally.dots.push(photo.screen.quality.completeness());
        let mut found = 0;
        for truth in &shot.lights {
            let miss = photo
                .lights
                .iter()
                .map(|l| (l.center - truth).norm())
                .fold(f64::INFINITY, f64::min);
            if miss <= near {
                found += 1;
                tally.light_errors.push(miss);
            }
        }
        tally.lights += 6;
        tally.lights_found += found;
        tally.extra += photo.lights.len() - found.min(photo.lights.len());
        if found < 6 || photo.lights.len() > 6 {
            tally.notes.push(format!(
                "{seed} yaw {yaw:.2}: {found} of 6 lights, {} in all",
                photo.lights.len()
            ));
        }
        if shot_number == 1 {
            middle_lights.clone_from(&shot.lights);
        }
        photos.push(photo);
        images.push(shot.photo);
    }
    if photos.len() < 3 {
        tally.refused.push("no screen".into());
        return;
    }
    let survey = if hide {
        // The marker is only missing from the lights, and a closer look would find it.
        Survey::new(room.size, picture, &photos, &more)
    } else {
        let (aspect, images) = (room.pattern.aspect(), images.iter().collect::<Vec<_>>());
        Survey::looking_closer(room.size, picture, aspect, &mut photos, &images, &more)
    };
    let survey = match survey {
        Ok(survey) => survey,
        Err(why) => return tally.refuse(seed, &why),
    };
    match survey.markers().and_then(|six| survey.measure(six)) {
        Ok(fit) => tally.solve(seed, &room, &fit),
        Err(why) => {
            tally.refuse(seed, &why);
            // Someone looking at the middle photo would pick the lights closest to the markers.
            let truth = &middle_lights;
            let near = FOUND_WITHIN * f64::from(phone.size.0.max(phone.size.1));
            let offered: Vec<Option<Point2<f64>>> = survey
                .lights()
                .map(|lights| lights[1].map(|light| photos[1].lights[light].center))
                .collect();
            let pick = |truth: &Point2<f64>| {
                offered
                    .iter()
                    .enumerate()
                    .filter_map(|(i, light)| Some((i, (light.as_ref()? - truth).norm())))
                    .filter(|(_, miss)| *miss <= near)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            };
            let picked: Option<Vec<usize>> = truth.iter().map(pick).collect();
            let result = match picked.and_then(|six| six.try_into().ok()) {
                Some(six) => survey.measure(six).map_err(|why| why.to_string()),
                None => Err("a marker is not offered".to_owned()),
            };
            let outcome = match result {
                Ok(fit) => {
                    tally.picked += 1;
                    format!("{:.1} mm off", 1e3 * worst_error(&room, &fit))
                }
                Err(why) => why,
            };
            tally.notes.push(format!(
                "{seed}: picked by hand from {}: {outcome}",
                offered.len()
            ));
        }
    }
}

/// How far the worst marker is from its true place, in meters.
fn worst_error(room: &Room, fit: &PhoneFit) -> f64 {
    marker_errors(room, fit).into_iter().fold(0.0, f64::max)
}

/// The movement and scaling that take the true markers to the fitted ones best. A tracker only
/// sees directions, so the scale doesn't change where it aims.
fn to_fit(room: &Room, fit: &PhoneFit) -> Similarity3<f64> {
    let truth = fit.markers_m.map(|marker| {
        let distance = |m: &&Marker| (m.light - marker).norm();
        let nearest = room
            .markers
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)));
        nearest.expect("there are markers").light
    });
    let middle =
        |points: &[Point3<f64>; 6]| points.iter().map(|p| p.coords).sum::<Vector3<f64>>() / 6.0;
    let (from, to) = (middle(&truth), middle(&fit.markers_m));
    let spread: Matrix3<f64> = truth
        .iter()
        .zip(&fit.markers_m)
        .map(|(a, b)| (b.coords - to) * (a.coords - from).transpose())
        .sum();
    let svd = spread.svd(true, true);
    let (u, v) = (svd.u.expect("asked for"), svd.v_t.expect("asked for"));
    let keep = Matrix3::from_diagonal(&Vector3::new(1.0, 1.0, (u * v).determinant().signum()));
    let rotation = Rotation3::from_matrix_unchecked(u * keep * v);
    let along =
        |(a, b): (&Point3<f64>, &Point3<f64>)| (b.coords - to).dot(&(rotation * (a.coords - from)));
    let length: f64 = truth.iter().map(|a| (a.coords - from).norm_squared()).sum();
    let scale = truth.iter().zip(&fit.markers_m).map(along).sum::<f64>() / length;
    Similarity3::from_parts(
        Translation3::from(to - rotation * from * scale),
        rotation.into(),
        scale,
    )
}

/// How far from its target a perfect tracker aims with `fit`, in meters. See
/// [`Tally::aim_errors`] for the places.
fn aim_errors(room: &Room, fit: &PhoneFit) -> [Vec<f64>; 4] {
    let calibration = fit.calibration().cast::<f64>();
    let moved = to_fit(room, fit);
    let [w, h] = room.size;
    let shooter = Point3::new(0.6 * w, 0.6 * h, -1.4 * w);
    let ring = |x: f64, y: f64| {
        [
            (-x, -y),
            (0.0, -y),
            (x, -y),
            (-x, 0.0),
            (x, 0.0),
            (-x, y),
            (0.0, y),
            (x, y),
        ]
        .map(|(x, y)| (0.5 + x, 0.5 + y))
        .to_vec()
    };
    let places = [
        [ring(0.05, 0.1), vec![(0.5, 0.5)]].concat(),
        ring(0.17, 0.3),
        ring(0.42, 0.4),
        ring(0.495, 0.495),
    ];
    places.map(|places| {
        let error = |(u, v): (f64, f64)| {
            let from = (moved * shooter).coords;
            let toward = moved * (room.place_of(u, v) - shooter);
            let Some((at, _)) = calibration.aim_from_ray(&from, &toward) else {
                return f64::INFINITY;
            };
            ((at.x - u) * w).hypot((at.y - v) * h)
        };
        places.into_iter().map(error).collect()
    })
}

/// How far each marker is from its true place, in meters. A flat picture says where the markers
/// are and how big everything is. A projected one doesn't, so there only the shape they make
/// counts.
fn marker_errors(room: &Room, fit: &PhoneFit) -> [f64; 6] {
    let moved = match room.pattern.picture() {
        Picture::Flat => Similarity3::identity(),
        Picture::Projected => to_fit(room, fit),
    };
    fit.markers_m.map(|marker| {
        room.markers
            .iter()
            .map(|truth| (moved * truth.light - marker).norm())
            .fold(f64::INFINITY, f64::min)
    })
}

impl Tally {
    fn solve(&mut self, seed: u64, room: &Room, fit: &PhoneFit) {
        let worst = worst_error(room, fit);
        self.solved += 1;
        self.against_expected.push(worst / fit.error_m);
        self.marker_errors
            .push(marker_errors(room, fit).iter().sum::<f64>() / 6.0);
        for (all, errors) in self.aim_errors.iter_mut().zip(aim_errors(room, fit)) {
            all.extend(errors);
        }
        // Farther off than the solver ever expects from a calibration it accepts.
        if worst > max_error_m(room.pattern.picture()) {
            self.wrong += 1;
            self.notes.push(format!(
                "{seed}: WRONG, a marker is {:.1} mm off, {:.0} inch, rms {:.2}, expected {:.1} mm",
                worst * 1e3,
                room.size[0].hypot(room.size[1]) / 0.0254,
                fit.rms_px,
                fit.error_m * 1e3
            ));
        }
    }

    fn refuse(&mut self, seed: u64, why: &PhoneError) {
        self.notes.push(format!("{seed}: refused, {why}"));
        self.refused.push(why.to_string());
    }
}

fn percentile(values: &mut [f64], share: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(f64::total_cmp);
    values[((values.len() - 1) as f64 * share).round() as usize]
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let set = arguments.first().map_or("tune", String::as_str);
    let first = match set {
        "tune" => 0,
        "judge" => 1_000_000,
        one => one.parse().expect("tune, judge or a room's number"),
    };
    let count: u64 = arguments.get(1).map_or(40, |n| n.parse().expect("a count"));
    let hide = arguments.iter().any(|word| word == "hide");
    let red = arguments.iter().any(|word| word == "red");
    let picture = if arguments.iter().any(|word| word == "projector") {
        Picture::Projected
    } else {
        Picture::Flat
    };
    let pictures = arguments
        .iter()
        .find_map(|word| word.strip_prefix("pictures="));
    let task = Task {
        hide,
        picture,
        red,
        pictures: pictures.map_or(3, |n| n.parse().expect("a count")),
    };
    let next = AtomicU64::new(first);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let tallies: Vec<Tally> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut tally = Tally::default();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed >= first + count {
                            return tally;
                        }
                        run_room(seed, task, &mut tally);
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("a worker failed"))
            .collect()
    });
    let mut all = Tally::default();
    for t in tallies {
        all.photos += t.photos;
        all.screens += t.screens;
        all.cropped += t.cropped;
        all.dots.extend(t.dots);
        all.lights += t.lights;
        all.lights_found += t.lights_found;
        all.extra += t.extra;
        all.light_errors.extend(t.light_errors);
        all.solved += t.solved;
        all.wrong += t.wrong;
        all.marker_errors.extend(t.marker_errors);
        all.against_expected.extend(t.against_expected);
        for (all, errors) in all.aim_errors.iter_mut().zip(t.aim_errors) {
            all.extend(errors);
        }
        all.refused.extend(t.refused);
        all.picked += t.picked;
        all.notes.extend(t.notes);
    }
    all.notes.sort();
    for note in &all.notes {
        println!("{note}");
    }
    println!(
        "screens found      {} of {} photos",
        all.screens, all.photos
    );
    println!(
        "fewest dots seen   {:.0} %",
        100.0 * percentile(&mut all.dots, 0.0)
    );
    println!("border misjudged   {}", all.cropped);
    println!(
        "lights found       {} of {}, {} extra",
        all.lights_found, all.lights, all.extra
    );
    println!(
        "light error        {:.2} px median, {:.2} px at 95 %",
        percentile(&mut all.light_errors, 0.5),
        percentile(&mut all.light_errors, 0.95)
    );
    println!(
        "calibrations       {} of {count}, {} wrong, {} refused, {} of those work with the markers picked by hand",
        all.solved,
        all.wrong,
        all.refused.len(),
        all.picked
    );
    println!(
        "marker error       {:.2} mm median, {:.2} mm at 95 %",
        1e3 * percentile(&mut all.marker_errors, 0.5),
        1e3 * percentile(&mut all.marker_errors, 0.95)
    );
    let places = ["middle", "around the code", "outer dots", "edge"];
    for (place, errors) in places.into_iter().zip(&mut all.aim_errors) {
        println!(
            "aim error          {:.2} mm median, {:.2} mm at 95 %: {place}",
            1e3 * percentile(errors, 0.5),
            1e3 * percentile(errors, 0.95)
        );
    }
    println!(
        "worst / expected   {:.2} median, {:.2} at 95 %, {:.2} at most",
        percentile(&mut all.against_expected, 0.5),
        percentile(&mut all.against_expected, 0.95),
        percentile(&mut all.against_expected, 1.0)
    );
}
