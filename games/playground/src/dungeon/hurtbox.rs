//! Invisible shapes that shots hit. They hang on the joints of a creature, so they follow its
//! clips. Its mesh does not: Bevy tests a ray against a skinned mesh as it was modeled.

use bevy::math::Affine3A;
use bevy::prelude::*;
use serde::Deserialize;

#[derive(Component, Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Hurtbox {
    /// What the shot hit, for example `head`.
    #[serde(rename = "hurtbox")]
    pub(crate) part: String,
    #[serde(flatten)]
    solid: Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "shape", rename_all = "lowercase")]
enum Solid {
    /// Stands along Y. `half` is the distance from the center to the middle of each cap.
    Capsule { radius: f32, half: f32 },
    /// Reaches from -1 to 1 on every axis. Its node gives it a size.
    Box,
}

impl Hurtbox {
    /// A box for something that is not a creature.
    pub(crate) const fn block() -> Self {
        Self {
            part: String::new(),
            solid: Solid::Box,
        }
    }

    /// Reads the extras of a glTF node. Returns `None` for a node that is not a hurtbox.
    pub(crate) fn read(extras: &str) -> Option<Self> {
        serde_json::from_str(extras).ok()
    }

    /// Where a ray enters, in lengths of `along`. `at` places the shape in the world.
    pub(crate) fn enters(&self, at: &Affine3A, from: Vec3, along: Vec3) -> Option<f32> {
        // The scale of the node flattens the shape, so the ray moves into its space instead.
        let inverse = at.inverse();
        let from = inverse.transform_point3(from);
        let along = inverse.transform_vector3(along);
        match self.solid {
            Solid::Capsule { radius, half } => {
                let flat = Vec3::new(1.0, 0.0, 1.0);
                let side = first_root(from * flat, along * flat, radius)
                    .filter(|t| (from.y + along.y * t).abs() <= half);
                let caps = [half, -half].map(|y| first_root(from - Vec3::Y * y, along, radius));
                side.into_iter()
                    .chain(caps.into_iter().flatten())
                    .min_by(f32::total_cmp)
            }
            Solid::Box => {
                let (a, b) = ((-1.0 - from) / along, (1.0 - from) / along);
                let near = a.min(b).max_element();
                let far = a.max(b).min_element();
                (near <= far && near > 0.0).then_some(near)
            }
        }
    }
}

/// Where a ray first comes within `radius` of the origin.
fn first_root(from: Vec3, along: Vec3, radius: f32) -> Option<f32> {
    let a = along.length_squared();
    let b = from.dot(along);
    let c = from.length_squared() - radius * radius;
    let root = b * b - a * c;
    (a > 0.0 && root >= 0.0)
        .then(|| (-b - root.sqrt()) / a)
        .filter(|t| *t > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAPSULE: &str = r#"{"hurtbox":"head","shape":"capsule","radius":0.5,"half":1.0}"#;
    const BOX: &str = r#"{"hurtbox":"lid","shape":"box"}"#;

    fn shoot(extras: &str, at: Transform, from: Vec3) -> Option<f32> {
        let hurtbox = Hurtbox::read(extras).unwrap();
        hurtbox.enters(&at.compute_affine(), from, Vec3::NEG_Z)
    }

    #[test]
    fn a_capsule_is_hit_on_its_side_and_its_caps() {
        let still = Transform::default();
        let cases = [
            (Vec3::new(0.0, 0.0, 5.0), Some(4.5)),
            (Vec3::new(0.0, 1.0, 5.0), Some(4.5)),
            (Vec3::new(0.0, 1.3, 5.0), Some(4.6)),
            (Vec3::new(0.0, 1.6, 5.0), None),
            (Vec3::new(0.6, 0.0, 5.0), None),
            (Vec3::new(0.0, 0.0, -5.0), None),
        ];
        for (from, want) in cases {
            let got = shoot(CAPSULE, still, from);
            let close = got.zip(want).is_some_and(|(a, b)| (a - b).abs() < 1e-4);
            assert!(close || got == want, "{from}: {got:?}, not {want:?}");
        }
    }

    #[test]
    fn a_shape_follows_the_turn_and_the_scale_of_its_joint() {
        let lying = Transform::from_rotation(Quat::from_rotation_z(1.570_796_4));
        assert!(shoot(CAPSULE, lying, Vec3::new(1.2, 0.0, 5.0)).is_some());
        assert!(shoot(CAPSULE, lying, Vec3::new(0.0, 1.2, 5.0)).is_none());

        let flat = Transform::from_scale(Vec3::new(1.0, 1.0, 0.1));
        let depth = shoot(CAPSULE, flat, Vec3::Z * 5.0).unwrap();
        assert!((depth - 4.95).abs() < 1e-4, "{depth}");
        assert!(shoot(BOX, flat, Vec3::new(0.9, 0.9, 5.0)).is_some());
        assert!(shoot(BOX, flat, Vec3::new(1.1, 0.0, 5.0)).is_none());
    }

    #[test]
    fn other_nodes_are_not_hurtboxes() {
        assert_eq!(Hurtbox::read(r#"{"name":"lamp"}"#), None);
    }
}
