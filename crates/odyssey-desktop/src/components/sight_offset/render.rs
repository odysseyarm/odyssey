//! Paints the model into a picture: soft light from the upper left, and an ink outline.

use super::mesh::{Vec3, add, dot, normalize, sub};
use super::model::{Finish, Part};

/// How far the viewer is from the middle of the model, in millimeters.
const DISTANCE: f32 = 900.0;
const NOTHING: u8 = u8::MAX;

pub(super) type Color = [f32; 3];

/// Colors of the drawing, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Inks {
    pub(super) background: Color,
    pub(super) outline: Color,
    pub(super) slide: Color,
    pub(super) frame: Color,
    pub(super) grip: Color,
    pub(super) recess: Color,
    pub(super) tracker: Color,
    pub(super) bezel: Color,
    pub(super) glass: Color,
    pub(super) sight_line: Color,
    pub(super) measure: Color,
}

impl Inks {
    fn of(&self, finish: Finish) -> Color {
        match finish {
            Finish::Slide => self.slide,
            Finish::Frame => self.frame,
            Finish::Grip => self.grip,
            Finish::Recess => self.recess,
            Finish::Tracker => self.tracker,
            Finish::Bezel => self.bezel,
            Finish::Glass => self.glass,
            Finish::SightLine => self.sight_line,
            Finish::Measure => self.measure,
        }
    }
}

/// Where the model lands in the picture.
#[derive(Clone, Copy, Debug)]
pub(super) struct Camera {
    /// Turns a direction so x points right, y down and z away from the viewer.
    pub(super) axes: [Vec3; 3],
    pub(super) middle: Vec3,
    /// Pixels to a millimeter at the middle.
    pub(super) scale: f32,
    /// Where the middle lands.
    pub(super) center: [f32; 2],
}

impl Camera {
    fn turn(&self, direction: Vec3) -> Vec3 {
        self.axes.map(|axis| dot(axis, direction))
    }

    /// Right and down in pixels, then the nearness: larger is nearer.
    pub(super) fn project(&self, point: Vec3) -> Vec3 {
        let [x, y, z] = self.turn(sub(point, self.middle));
        let near = DISTANCE / (DISTANCE + z);
        [
            self.center[0] + x * near * self.scale,
            self.center[1] + y * near * self.scale,
            near,
        ]
    }
}

/// What a sample shows. It is shaded once the nearest side is known.
#[derive(Clone, Copy)]
struct Sample {
    near: f32,
    body: u8,
    finish: Finish,
    normal: Vec3,
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|part| a[part] + (b[part] - a[part]) * t)
}

/// Light on a side that faces `normal`, seen from the viewer.
fn shade(base: Color, normal: Vec3, finish: Finish) -> Color {
    let key = normalize([-0.45, -0.85, -0.55]);
    let half = normalize(add(key, [0.0, 0.0, -1.0]));
    let lit = (dot(normal, key) * 0.5 + 0.5).powf(1.4);
    let color = base.map(|part| part * (0.5 + 0.72 * lit));
    // A little sky from above, so the tops read as tops.
    let color = mix(color, [1.0, 0.98, 0.96], 0.10 * (-normal[1]).max(0.0));
    let (sharp, gloss) = match finish {
        Finish::Glass => (60.0, 0.9),
        Finish::Bezel => (24.0, 0.28),
        _ => (18.0, 0.12),
    };
    mix(
        color,
        [1.0; 3],
        gloss * dot(normal, half).max(0.0).powf(sharp),
    )
}

/// Renders `parts` as rows of pixels in a picture of `size`. `density` is pixels to each unit of
/// the size, and `samples` how many samples across and down each averages.
pub(super) fn render<'a>(
    parts: impl IntoIterator<Item = &'a Part>,
    camera: &Camera,
    inks: &Inks,
    size: [f32; 2],
    density: f32,
    samples: usize,
) -> Vec<Color> {
    let [width, height] = size.map(|side| (side * density).round() as usize * samples);
    let fine = density * samples as f32;
    let mut seen = vec![
        Sample {
            near: 0.0,
            body: NOTHING,
            finish: Finish::Measure,
            normal: [0.0; 3],
        };
        width * height
    ];
    for part in parts {
        for triangle in &part.skin {
            let corners = triangle.map(|corner| {
                let [x, y, near] = camera.project(corner.at);
                [x * fine, y * fine, near]
            });
            let normals = triangle.map(|corner| camera.turn(corner.normal));
            fill(corners, [width, height], |at, near, [a, b, c]| {
                if near > seen[at].near {
                    seen[at] = Sample {
                        near,
                        body: part.body,
                        finish: part.finish,
                        normal: std::array::from_fn(|axis| {
                            normals[0][axis] * a + normals[1][axis] * b + normals[2][axis] * c
                        }),
                    };
                }
            });
        }
    }
    let ink = outline(&seen, width, height, fine);
    let color = |at: usize| {
        let sample = &seen[at];
        let base = if sample.body == NOTHING {
            inks.background
        } else if sample.finish.is_line() {
            return inks.of(sample.finish);
        } else {
            // Only sides that face the viewer show, so the ones that don't are bent past the
            // edge by smoothing.
            let [x, y, z] = sample.normal;
            shade(
                inks.of(sample.finish),
                normalize([x, y, -z.abs()]),
                sample.finish,
            )
        };
        mix(base, inks.outline, ink[at])
    };
    let mut picture = Vec::with_capacity(seen.len() / (samples * samples));
    for y in (0..height).step_by(samples) {
        for x in (0..width).step_by(samples) {
            let mut sum = [0.0; 3];
            for down in 0..samples {
                for right in 0..samples {
                    sum = add(sum, color((y + down) * width + x + right));
                }
            }
            picture.push(sum.map(|part| part / (samples * samples) as f32));
        }
    }
    picture
}

/// Calls `paint` for each sample inside a triangle, with its nearness and its weights.
fn fill(
    [a, b, c]: [Vec3; 3],
    [width, height]: [usize; 2],
    mut paint: impl FnMut(usize, f32, [f32; 3]),
) {
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-6 {
        return;
    }
    let range = |axis: usize, limit: usize| {
        let low = a[axis].min(b[axis]).min(c[axis]) - 0.5;
        let high = a[axis].max(b[axis]).max(c[axis]) - 0.5;
        (low.ceil().max(0.0) as usize)..((high.floor() + 1.0).clamp(0.0, limit as f32) as usize)
    };
    let edge = |p: Vec3, q: Vec3, x: f32, y: f32| {
        ((q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0])) / area
    };
    for row in range(1, height) {
        for column in range(0, width) {
            let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
            let weights = [edge(b, c, x, y), edge(c, a, x, y), edge(a, b, x, y)];
            if weights.iter().any(|weight| *weight < 0.0) {
                continue;
            }
            let near = a[2] * weights[0] + b[2] * weights[1] + c[2] * weights[2];
            paint(row * width + column, near, weights);
        }
    }
}

/// How much ink each sample gets: full along the silhouette, less where one body passes in front
/// of another.
fn outline(samples: &[Sample], width: usize, height: usize, fine: f32) -> Vec<f32> {
    let mut ink = vec![0.0_f32; samples.len()];
    let mut stamp = |x: usize, y: usize, radius: f32, strength: f32| {
        let reach = radius.ceil() as usize;
        for row in y.saturating_sub(reach)..(y + reach + 1).min(height) {
            for column in x.saturating_sub(reach)..(x + reach + 1).min(width) {
                let away = (row as f32 - y as f32).hypot(column as f32 - x as f32);
                let cover = (radius + 0.5 - away).clamp(0.0, 1.0) * strength;
                let at = row * width + column;
                ink[at] = ink[at].max(cover);
            }
        }
    };
    let deep = |near: f32| DISTANCE / near.max(1e-3) - DISTANCE;
    for y in 0..height - 1 {
        for x in 0..width - 1 {
            let at = y * width + x;
            let here = &samples[at];
            for next in [&samples[at + 1], &samples[at + width]] {
                if (here.body == NOTHING && next.body == NOTHING)
                    || here.body == 0
                    || next.body == 0
                {
                    continue;
                }
                if here.body == NOTHING || next.body == NOTHING {
                    stamp(x, y, 0.62 * fine, 1.0);
                } else if (deep(here.near) - deep(next.near)).abs() > 5.0 {
                    stamp(x, y, 0.42 * fine, 0.85);
                } else if here.body != next.body {
                    stamp(x, y, 0.25 * fine, 0.6);
                }
            }
        }
    }
    ink
}
