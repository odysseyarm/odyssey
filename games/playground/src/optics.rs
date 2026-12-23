//! The path of a shot. Shots follow the same rules as light, so a player hits what they see,
//! including a target seen in a reflection.
//!
//! The world is in screen widths scaled to a 1.6 m wide screen. The glass is the plane `z = 0`,
//! centered on the origin, with +Y up and +Z toward the player.

use bevy::math::Vec3;

/// Height of the calm water surface. `trace.wesl` receives the same value.
pub(crate) const WATER_Y: f32 = -0.22;
pub(crate) const SEABED_Y: f32 = -1.3;

/// Refractive index of air over that of water.
const ETA: f32 = 1.0 / 1.333;
/// Sine of the steepest angle to the surface at which a shot skips (10 degrees).
const SKIP_SINE: f32 = 0.1736;
const RANGE: f32 = 40.0;
const MAX_LEGS: usize = 4;
/// Keeps a new leg from hitting the surface it starts on.
const NUDGE: f32 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    Sphere {
        center: Vec3,
        radius: f32,
    },
    Block {
        center: Vec3,
        half: Vec3,
    },
    /// Faces the player.
    Disc {
        center: Vec3,
        radius: f32,
    },
}

impl Shape {
    fn distance(self, origin: Vec3, dir: Vec3) -> Option<f32> {
        match self {
            Self::Sphere { center, radius } => {
                let to = center - origin;
                let along = to.dot(dir);
                let miss = to.length_squared() - along * along;
                let depth = radius * radius - miss;
                (depth >= 0.0)
                    .then(|| along - depth.sqrt())
                    .filter(|t| *t > 0.0)
            }
            Self::Block { center, half } => {
                let inverse = dir.recip();
                let a = (center - half - origin) * inverse;
                let b = (center + half - origin) * inverse;
                let near = a.min(b).max_element();
                let far = a.max(b).min_element();
                (near <= far && near > 0.0).then_some(near)
            }
            Self::Disc { center, radius } => {
                let t = (center.z - origin.z) / dir.z;
                (t > 0.0 && (origin + dir * t).distance(center) <= radius).then_some(t)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Path {
    /// The start, every bend, and the end.
    pub(crate) points: Vec<Vec3>,
    /// Index of the shape the shot stopped at.
    pub(crate) hit: Option<usize>,
    /// Points on the water surface, in order.
    pub(crate) splashes: Vec<Vec3>,
    pub(crate) skips: u32,
}

/// Follows a shot from the glass until it hits a shape, the seabed or its range.
pub(crate) fn trace(glass: Vec3, dir: Vec3, shapes: &[Shape]) -> Path {
    let mut path = Path {
        points: vec![glass],
        hit: None,
        splashes: Vec::new(),
        skips: 0,
    };
    let (mut origin, mut dir) = (glass, dir.normalize_or(Vec3::NEG_Z));
    let mut wet = glass.y < WATER_Y;
    for _ in 0..MAX_LEGS {
        let struck = shapes
            .iter()
            .enumerate()
            .filter_map(|(index, shape)| Some((index, shape.distance(origin, dir)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        let plane = |y: f32| Some((y - origin.y) / dir.y).filter(|t| *t > 0.0 && t.is_finite());
        let surface = plane(WATER_Y).unwrap_or(f32::INFINITY);
        let floor = plane(SEABED_Y).filter(|_| wet).unwrap_or(f32::INFINITY);
        let stop = surface.min(floor).min(RANGE);
        if let Some((index, t)) = struck.filter(|(_, t)| *t <= stop) {
            path.points.push(origin + dir * t);
            path.hit = Some(index);
            return path;
        }
        let point = origin + dir * stop;
        path.points.push(point);
        if surface > stop {
            return path;
        }
        path.splashes.push(point);
        if wet {
            let out = dir.refract(Vec3::NEG_Y, 1.0 / ETA);
            if out == Vec3::ZERO {
                dir = dir.reflect(Vec3::NEG_Y);
            } else {
                (dir, wet) = (out, false);
            }
        } else if -dir.y < SKIP_SINE {
            dir = dir.reflect(Vec3::Y);
            path.skips += 1;
        } else {
            (dir, wet) = (dir.refract(Vec3::Y, ETA), true);
        }
        origin = point + dir * NUDGE;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    const EYE: Vec3 = Vec3::new(0.0, 0.08, 2.0);

    fn through(target: Vec3) -> (Vec3, Vec3) {
        let dir = target - EYE;
        (EYE + dir * (EYE.z / -dir.z), dir)
    }

    #[test]
    fn a_shot_at_a_reflection_hits_the_object_that_casts_it() {
        let center = Vec3::new(0.4, 0.13, -6.0);
        let mirrored = Vec3::new(center.x, 2.0 * WATER_Y - center.y, center.z);
        let (glass, dir) = through(mirrored);
        let path = trace(
            glass,
            dir,
            &[Shape::Sphere {
                center,
                radius: 0.07,
            }],
        );
        assert_eq!((path.hit, path.skips), (Some(0), 1));
    }

    #[test]
    fn a_steep_shot_bends_toward_the_normal() {
        let dir = Vec3::new(0.0, -1.0, -1.0).normalize();
        let path = trace(Vec3::ZERO, dir, &[]);
        assert_eq!(path.skips, 0);
        let below = (path.points[2] - path.points[1]).normalize();
        assert!((below.z / dir.z - ETA).abs() < 1e-4, "{below}");
    }

    #[test]
    fn a_shot_below_the_waterline_starts_in_the_water() {
        let (glass, dir) = through(Vec3::new(0.0, -0.85, -2.5));
        assert!(glass.y < WATER_Y);
        let path = trace(glass, dir, &[]);
        assert!(path.splashes.is_empty());
        assert!((path.points[1].y - SEABED_Y).abs() < 1e-4);
    }

    #[test]
    fn the_nearest_shape_stops_the_shot() {
        let block = |z| Shape::Block {
            center: Vec3::new(0.0, 0.0, z),
            half: Vec3::splat(0.1),
        };
        let path = trace(Vec3::ZERO, Vec3::NEG_Z, &[block(-3.0), block(-1.0)]);
        assert_eq!(path.hit, Some(1));
        assert!((path.points[1].z + 0.9).abs() < 1e-5);
    }
}
