//! Pictures of targets as a known camera would take them.

use nalgebra::{Isometry3, Point3, Translation3, UnitQuaternion, Vector2, Vector3};
use odyssey_lens_calibration::{Camera, Observation, Pattern, Target};

/// Repeatable noise (`SplitMix64`).
pub(crate) struct Noise(u64);

impl Noise {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// Evenly between -1 and 1.
    pub(crate) fn even(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
    }

    /// Bell curve with a standard deviation of 1.
    pub(crate) fn normal(&mut self) -> f64 {
        (0..12).map(|_| self.even() / 2.0).sum()
    }
}

/// Poses that a person might hold a target in: tilted up to 35° and not always in the middle.
pub(crate) fn poses(
    target: &Target,
    camera: &Camera,
    (width, height): (u16, u16),
    count: u64,
) -> Vec<Isometry3<f64>> {
    let points = target.points();
    let last = points[points.len() - 1];
    let middle = Translation3::new(-last[0] / 2.0, -last[1] / 2.0, 0.0);
    // So near that the target takes almost half of the picture.
    let (width, height) = (f64::from(width), f64::from(height));
    let near = 2.2 * camera.focal.x * f64::max(last[0] / width, last[1] / height);
    (0..count)
        .map(|seed| {
            let mut noise = Noise::new(seed * 7919 + 1);
            let mut upto = |most: f64| noise.even() * most;
            let turn = UnitQuaternion::from_euler_angles(upto(0.6), upto(0.6), upto(0.3));
            let away = near * (1.15 + upto(0.15));
            let reach = 0.1 * away / camera.focal.x;
            Translation3::new(upto(reach * width), upto(reach * height), away) * turn * middle
        })
        .collect()
}

/// A grayscale picture of `target`, a little blurred and noisy and lit more on one side.
pub(crate) fn picture(
    target: &Target,
    camera: &Camera,
    pose: &Isometry3<f64>,
    (width, height): (u16, u16),
    seed: u64,
) -> Vec<u8> {
    const SAMPLES: u16 = 5;
    /// Side of the square over which a pixel gathers light, in pixels.
    const BLUR: f64 = 1.5;
    let mut noise = Noise::new(seed);
    let from_camera = pose.inverse();
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let mut light = 0.0;
            for sample in 0..SAMPLES * SAMPLES {
                let offset = |step: u16| (f64::from(step) + 0.5) / f64::from(SAMPLES) - 0.5;
                let pixel = Vector2::new(
                    f64::from(x) + BLUR * offset(sample % SAMPLES),
                    f64::from(y) + BLUR * offset(sample / SAMPLES),
                );
                let ray = from_camera.rotation * camera.undistort(&pixel).push(1.0);
                let eye = from_camera.translation.vector;
                let place = eye - ray * (eye.z / ray.z);
                light += if is_dark(target, place.x, place.y) {
                    35.0
                } else {
                    200.0
                };
            }
            let shade = 0.75 + 0.25 * f64::from(x) / f64::from(width);
            let value = light / f64::from(SAMPLES * SAMPLES) * shade + 1.5 * noise.normal();
            pixels.push(value.round() as u8);
        }
    }
    pixels
}

fn is_dark(target: &Target, x: f64, y: f64) -> bool {
    if target.pattern != Pattern::Chessboard {
        let radius = target.circle_mm / 2000.0;
        return target
            .points()
            .iter()
            .any(|point| (x - point[0]).hypot(y - point[1]) < radius);
    }
    let pitch = target.pitch_mm / 1000.0;
    let (col, row) = (
        (x / pitch).floor() as i64 + 1,
        (y / pitch).floor() as i64 + 1,
    );
    let on_board =
        (0..=i64::from(target.cols)).contains(&col) && (0..=i64::from(target.rows)).contains(&row);
    on_board && (col + row) % 2 == 0
}

/// Where the camera sees each corner of a chessboard, wrong by about `error` pixels.
pub(crate) fn corners(
    target: &Target,
    camera: &Camera,
    pose: &Isometry3<f64>,
    error: f64,
    noise: &mut Noise,
) -> Observation {
    let image = target
        .points()
        .into_iter()
        .map(|[x, y]| {
            let pixel = camera.project(&(pose * Point3::new(x, y, 0.0)).coords);
            [
                pixel.x + error * noise.normal(),
                pixel.y + error * noise.normal(),
            ]
        })
        .collect();
    Observation { image }
}

/// Where the camera sees the middle of each circle, which is not where it sees the circle's center.
pub(crate) fn circles(target: &Target, camera: &Camera, pose: &Isometry3<f64>) -> Observation {
    const EDGE: u32 = 720;
    let radius = target.circle_mm / 2000.0;
    let image = target
        .points()
        .into_iter()
        .map(|[x, y]| {
            let outline: Vec<Vector2<f64>> = (0..EDGE)
                .map(|step| {
                    let angle = std::f64::consts::TAU * f64::from(step) / f64::from(EDGE);
                    let edge =
                        Vector3::new(x + radius * angle.cos(), y + radius * angle.sin(), 0.0);
                    camera.project(&(pose * Point3::from(edge)).coords)
                })
                .collect();
            let (mut area, mut sum) = (0.0, Vector2::zeros());
            for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
                area += a.perp(b);
                sum += (a + b) * a.perp(b);
            }
            (sum / (3.0 * area)).into()
        })
        .collect();
    Observation { image }
}
