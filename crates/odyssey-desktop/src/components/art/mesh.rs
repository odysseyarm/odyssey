//! Solids for the drawings of devices, built from a few outlines.
//!
//! Millimeters: x to the right, y down and z toward the screen.

use std::collections::HashMap;

pub(in crate::components) type Vec3 = [f32; 3];

/// Corners between sides that meet at less than about 40 degrees are shaded as one curve.
const SMOOTH_COS: f32 = 0.77;

pub(in crate::components) fn sub(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

pub(in crate::components) fn add(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|axis| a[axis] + b[axis])
}

pub(in crate::components) fn dot(a: Vec3, b: Vec3) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(in crate::components) fn normalize(v: Vec3) -> Vec3 {
    let length = dot(v, v).sqrt().max(1e-9);
    v.map(|part| part / length)
}

/// A corner of a triangle: where it is and which way the surface faces there.
#[derive(Clone, Copy, Debug)]
pub(in crate::components) struct Corner {
    pub(in crate::components) at: Vec3,
    pub(in crate::components) normal: Vec3,
}

pub(in crate::components) type Triangle = [Corner; 3];

/// Points of an outline in the plane it is swept through.
type Outline = Vec<[f32; 2]>;

/// Rounds each corner of a closed outline by its radius: `[x, y, radius]`.
pub(in crate::components) fn rounded(corners: &[[f32; 3]]) -> Outline {
    const STEPS: usize = 6;
    let count = corners.len();
    let mut outline = Vec::new();
    for at in 0..count {
        let [x, y, radius] = corners[at];
        let toward = |[ox, oy, _]: [f32; 3]| {
            let (dx, dy) = (ox - x, oy - y);
            let length = dx.hypot(dy);
            let reach = radius.min(length * 0.5) / length;
            [x + dx * reach, y + dy * reach]
        };
        if radius <= 0.0 {
            outline.push([x, y]);
            continue;
        }
        let start = toward(corners[(at + count - 1) % count]);
        let end = toward(corners[(at + 1) % count]);
        for step in 0..=STEPS {
            let t = step as f32 / STEPS as f32;
            let blend = |a: f32, b: f32, c: f32| {
                (1.0 - t).powi(2) * a + 2.0 * t * (1.0 - t) * b + t * t * c
            };
            outline.push([blend(start[0], x, end[0]), blend(start[1], y, end[1])]);
        }
    }
    outline.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 0.02);
    outline
}

/// A rectangle around `center`, with the corners at its top and bottom rounded separately.
pub(in crate::components) fn rectangle(
    [x, y]: [f32; 2],
    [width, height]: [f32; 2],
    top: f32,
    bottom: f32,
) -> Outline {
    let (w, h) = (width / 2.0, height / 2.0);
    rounded(&[
        [x - w, y - h, top],
        [x + w, y - h, top],
        [x + w, y + h, bottom],
        [x - w, y + h, bottom],
    ])
}

pub(in crate::components) fn circle([x, y]: [f32; 2], radius: f32) -> Outline {
    const STEPS: usize = 32;
    (0..STEPS)
        .map(|step| {
            let (sin, cos) = (std::f32::consts::TAU * step as f32 / STEPS as f32).sin_cos();
            [x + radius * cos, y + radius * sin]
        })
        .collect()
}

/// Twice the area, positive when the outline turns from the first axis to the second.
fn area(outline: &[[f32; 2]]) -> f32 {
    (0..outline.len())
        .map(|at| {
            let ([ax, ay], [bx, by]) = (outline[at], outline[(at + 1) % outline.len()]);
            ax * by - ay * bx
        })
        .sum()
}

/// Moves an outline inward by `distance`.
fn inset(outline: &[[f32; 2]], distance: f32) -> Outline {
    let count = outline.len();
    let side = area(outline).signum();
    let normal = |a: [f32; 2], b: [f32; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let length = dx.hypot(dy).max(1e-6);
        [-dy / length * side, dx / length * side]
    };
    (0..count)
        .map(|at| {
            let here = outline[at];
            let before = normal(outline[(at + count - 1) % count], here);
            let after = normal(here, outline[(at + 1) % count]);
            let sum = [before[0] + after[0], before[1] + after[1]];
            let length = sum[0].hypot(sum[1]).max(1e-6);
            // Longer at a corner, so both of its sides move by the full distance.
            let reach = distance * (2.0 / length).min(1.6);
            [
                here[0] + sum[0] / length * reach,
                here[1] + sum[1] / length * reach,
            ]
        })
        .collect()
}

/// Cuts a simple outline into triangles of point indices.
fn triangulate(outline: &[[f32; 2]]) -> Vec<[usize; 3]> {
    let side = area(outline).signum();
    let turn = |a: usize, b: usize, c: usize| {
        let ([ax, ay], [bx, by], [cx, cy]) = (outline[a], outline[b], outline[c]);
        ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)) * side
    };
    let mut left: Vec<usize> = (0..outline.len()).collect();
    let mut triangles = Vec::new();
    while left.len() > 3 {
        let count = left.len();
        let ear = (0..count).find(|&at| {
            let (a, b, c) = (
                left[(at + count - 1) % count],
                left[at],
                left[(at + 1) % count],
            );
            turn(a, b, c) > 0.0
                && left.iter().all(|&p| {
                    p == a
                        || p == b
                        || p == c
                        || turn(a, b, p) < 0.0
                        || turn(b, c, p) < 0.0
                        || turn(c, a, p) < 0.0
                })
        });
        let Some(at) = ear else { break };
        triangles.push([
            left[(at + count - 1) % count],
            left[at],
            left[(at + 1) % count],
        ]);
        left.remove(at);
    }
    if let [a, b, c] = left[..] {
        triangles.push([a, b, c]);
    }
    triangles
}

/// The rounded end of a sweep, from its cap inward: how deep, and how far the outline is inset.
fn rounding(bevel: f32) -> [[f32; 2]; 4] {
    std::array::from_fn(|step| {
        let (sin, cos) = (std::f32::consts::FRAC_PI_2 * step as f32 / 3.0).sin_cos();
        [bevel * (1.0 - cos), bevel * (1.0 - sin)]
    })
}

/// Sweeps `outline` from `start` to `end` along the third axis, with rounded ends. `place` puts
/// a point of the outline and its distance along the sweep into the scene.
fn sweep(
    outline: &[[f32; 2]],
    [start, end]: [f32; 2],
    bevel: f32,
    place: impl Fn([f32; 2], f32) -> Vec3,
) -> Vec<Triangle> {
    let steps = rounding(bevel);
    let ring = |inward: f32, at: f32| -> Vec<Vec3> {
        inset(outline, inward)
            .into_iter()
            .map(|point| place(point, at))
            .collect()
    };
    let rings: Vec<_> = steps
        .iter()
        .map(|[deep, inward]| ring(*inward, start + deep))
        .chain(
            steps
                .iter()
                .rev()
                .map(|[deep, inward]| ring(*inward, end - deep)),
        )
        .collect();
    let caps = triangulate(outline);
    let (first, last) = (&rings[0], &rings[rings.len() - 1]);
    let ends = caps
        .into_iter()
        .flat_map(|[a, b, c]| [[first[a], first[c], first[b]], [last[a], last[b], last[c]]]);
    let forward = sub(place([0.0; 2], 1.0), place([0.0; 2], 0.0));
    let flip = facing(outline, &place, forward);
    let mut skin = smooth(join(&rings), flip);
    skin.extend(smooth(ends.collect(), flip));
    skin
}

/// Whether triangles built around `outline` have to be turned over to face out.
fn facing(outline: &[[f32; 2]], place: &impl Fn([f32; 2], f32) -> Vec3, forward: Vec3) -> bool {
    let right = sub(place([1.0, 0.0], 0.0), place([0.0; 2], 0.0));
    let down = sub(place([0.0, 1.0], 0.0), place([0.0; 2], 0.0));
    dot(cross(right, down), forward) * area(outline) < 0.0
}

/// Joins rings with the same number of points into a skin.
fn join(rings: &[Vec<Vec3>]) -> Vec<[Vec3; 3]> {
    let mut triangles = Vec::new();
    for pair in rings.windows(2) {
        let count = pair[0].len();
        for at in 0..count {
            let next = (at + 1) % count;
            let (a, b, c, d) = (pair[0][at], pair[0][next], pair[1][next], pair[1][at]);
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
    }
    triangles
}

/// Gives each corner the direction of the sides around it that belong to the same curve.
fn smooth(triangles: Vec<[Vec3; 3]>, flip: bool) -> Vec<Triangle> {
    let key = |point: Vec3| point.map(|part| (part * 200.0).round() as i32);
    let mut around: HashMap<[i32; 3], Vec<Vec3>> = HashMap::new();
    let sides: Vec<([Vec3; 3], Vec3)> = triangles
        .into_iter()
        .map(|[a, b, c]| if flip { [a, c, b] } else { [a, b, c] })
        // Its length is twice the area, so large sides count for more.
        .map(|[a, b, c]| ([a, b, c], cross(sub(b, a), sub(c, a))))
        .filter(|(_, normal)| dot(*normal, *normal) > 1e-8)
        .collect();
    for (corners, normal) in &sides {
        for corner in corners {
            around.entry(key(*corner)).or_default().push(*normal);
        }
    }
    sides
        .into_iter()
        .map(|(corners, normal)| {
            let own = normalize(normal);
            corners.map(|at| Corner {
                at,
                normal: normalize(
                    around[&key(at)]
                        .iter()
                        .filter(|other| dot(normalize(**other), own) > SMOOTH_COS)
                        .fold([0.0; 3], |sum, other| add(sum, *other)),
                ),
            })
        })
        .collect()
}

/// A bar along z whose cross section is `outline`, `[x, y]`.
pub(in crate::components) fn bar(
    outline: &[[f32; 2]],
    ends: [f32; 2],
    bevel: f32,
) -> Vec<Triangle> {
    sweep(outline, ends, bevel, |[x, y], z| [x, y, z])
}

/// A plate seen from the side: `outline` is `[z, y]` and `ends` its left and right.
pub(in crate::components) fn plate(
    outline: &[[f32; 2]],
    ends: [f32; 2],
    bevel: f32,
) -> Vec<Triangle> {
    sweep(outline, ends, bevel, |[z, y], x| [x, y, z])
}

/// A slab seen from above: `outline` is `[x, z]` and `ends` its top and bottom.
pub(in crate::components) fn slab(
    outline: &[[f32; 2]],
    ends: [f32; 2],
    bevel: f32,
) -> Vec<Triangle> {
    sweep(outline, ends, bevel, |[x, z], y| [x, y, z])
}

/// A bar with a round opening in its front that narrows from `wide` to `narrow` over `deep`.
/// `front` is how far forward the bar reaches at each height.
pub(in crate::components) fn windowed(
    outline: &[[f32; 2]],
    back: f32,
    front: impl Fn(f32) -> f32,
    [x, y]: [f32; 2],
    [wide, narrow, deep]: [f32; 3],
) -> Vec<Triangle> {
    const BEVEL: f32 = 0.6;
    let outline = divided(outline, 1.2);
    let edge = |inward: f32, z: &dyn Fn(f32) -> f32| -> Vec<Vec3> {
        inset(&outline, inward)
            .into_iter()
            .map(|[px, py]| [px, py, z(py)])
            .collect()
    };
    let hole = |radius: f32, behind: f32| -> Vec<Vec3> {
        outline
            .iter()
            .map(|[px, py]| {
                let away = (px - x).hypot(py - y);
                let py = y + (py - y) / away * radius;
                [x + (px - x) / away * radius, py, front(py) - behind]
            })
            .collect()
    };
    let rings = [
        edge(8.0, &|_| back),
        edge(BEVEL, &|_| back),
        edge(0.0, &|_| back + BEVEL),
        edge(0.0, &|py| front(py) - BEVEL),
        edge(BEVEL, &front),
        hole(wide, 0.0),
        hole(narrow, deep),
    ];
    smooth(join(&rings), area(&outline) < 0.0)
}

/// Adds points to an outline so that none are farther apart than `step`.
fn divided(outline: &[[f32; 2]], step: f32) -> Outline {
    (0..outline.len())
        .flat_map(|at| {
            let (a, b) = (outline[at], outline[(at + 1) % outline.len()]);
            let parts = ((b[0] - a[0]).hypot(b[1] - a[1]) / step).ceil().max(1.0);
            (0..parts as usize).map(move |part| {
                let t = part as f32 / parts;
                [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
            })
        })
        .collect()
}

/// Turns an outline `[radius, z]` around a line along z at `[x, y]`.
pub(in crate::components) fn turned([x, y]: [f32; 2], outline: &[[f32; 2]]) -> Vec<Triangle> {
    const STEPS: usize = 48;
    let ring = |[radius, z]: [f32; 2]| -> Vec<Vec3> {
        (0..STEPS)
            .map(|step| {
                let angle = std::f32::consts::TAU * step as f32 / STEPS as f32;
                [x + radius * angle.cos(), y + radius * angle.sin(), z]
            })
            .collect()
    };
    let rings: Vec<_> = outline.iter().map(|point| ring(*point)).collect();
    smooth(join(&rings), true)
}

/// A band `width` wide and `thick` through that follows `path`, `[z, y]`, in the plane x = 0.
pub(in crate::components) fn band(path: &[[f32; 2]], width: f32, thick: f32) -> Vec<Triangle> {
    let section = rectangle([0.0; 2], [width, thick], thick * 0.45, thick * 0.45);
    let rings: Vec<Vec<Vec3>> = (0..path.len())
        .map(|at| {
            let (a, b) = (
                path[at.saturating_sub(1)],
                path[(at + 1).min(path.len() - 1)],
            );
            let length = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-6);
            let along = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
            section
                .iter()
                .map(|[x, off]| {
                    [
                        *x,
                        path[at][1] + along[0] * off,
                        path[at][0] - along[1] * off,
                    ]
                })
                .collect()
        })
        .collect();
    smooth(join(&rings), true)
}

/// An open path with its corners rounded: `[z, y, radius]`.
pub(in crate::components) fn bent(corners: &[[f32; 3]]) -> Outline {
    let mut path = rounded(corners);
    // `rounded` closes the outline, so its first and last corners must have no radius.
    path.dedup();
    path
}

/// Stacks level cross sections from top to bottom: `[y, z of the front, z of the back, width]`.
pub(in crate::components) fn stacked(levels: &[[f32; 4]]) -> Vec<Triangle> {
    let rings: Vec<Vec<Vec3>> = levels
        .iter()
        .map(|[y, front, back, width]| {
            let size = [*width, front - back];
            let round = width * 0.46;
            rectangle([0.0, front.midpoint(*back)], size, round, round)
                .into_iter()
                .map(|[x, z]| [x, *y, z])
                .collect()
        })
        .collect();
    smooth(join(&rings), true)
}

/// Fills in a smooth run of values between the given ones.
pub(in crate::components) fn curve<const N: usize>(
    points: &[[f32; N]],
    steps: usize,
) -> Vec<[f32; N]> {
    let last = points.len() - 1;
    (0..=last * steps)
        .map(|step| {
            let (at, t) = ((step / steps).min(last - 1), step as f32 / steps as f32);
            let t = t - at as f32;
            let (p0, p1) = (points[at.saturating_sub(1)], points[at]);
            let (p2, p3) = (points[at + 1], points[(at + 2).min(last)]);
            std::array::from_fn(|part| {
                let (a, b, c, d) = (p0[part], p1[part], p2[part], p3[part]);
                0.5 * (2.0 * b
                    + (c - a) * t
                    + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                    + (3.0 * b - a - 3.0 * c + d) * t * t * t)
            })
        })
        .collect()
}

/// A round wire from `from` to `to`.
pub(in crate::components) fn wire(from: Vec3, to: Vec3, radius: f32) -> Vec<Triangle> {
    let along = normalize(sub(to, from));
    let aside = if along[1].abs() < 0.8 {
        [0.0, 1.0, 0.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let u = normalize(cross(along, aside));
    let v = cross(along, u);
    let ring = |center: Vec3| -> Vec<Vec3> {
        (0..6)
            .map(|step| {
                let (sin, cos) = (std::f32::consts::TAU * step as f32 / 6.0).sin_cos();
                std::array::from_fn(|axis| center[axis] + radius * (u[axis] * cos + v[axis] * sin))
            })
            .collect()
    };
    smooth(join(&[ring(from), ring(to)]), false)
}

/// A ball, for the end of a wire.
pub(in crate::components) fn ball([x, y, z]: Vec3, radius: f32) -> Vec<Triangle> {
    let arc: Vec<[f32; 2]> = (0..=6)
        .map(|step| {
            let (sin, cos) = (std::f32::consts::PI * step as f32 / 6.0).sin_cos();
            [radius * sin, z - radius * cos]
        })
        .collect();
    turned([x, y], &arc)
}
