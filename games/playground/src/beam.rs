//! The shape of a gun light. The viewer of the models includes this file too.

use bevy::prelude::*;

/// Position from the eye, in meters.
const AT: Vec3 = Vec3::new(0.1, -0.15, -0.2);
const LUMENS: f32 = 480_000.0;
/// Up to here a gun light has its normal brightness. Beyond, it grows with the distance, so that the
/// far wall stays visible.
const FULL: f32 = 3.0;
/// Radians between the middle of a beam and the edges of its bright part and of the whole.
const INNER: f32 = 0.07;
const OUTER: f32 = 0.21;

/// A light from beside the eye that points at `end`. `wide` multiplies its angle.
pub(crate) fn beam(eye: Vec3, end: Vec3, wide: f32) -> (Transform, SpotLight) {
    let from = eye + AT;
    let light = SpotLight {
        intensity: LUMENS * (from.distance(end) / FULL).max(1.0),
        color: Color::srgb(0.95, 0.97, 1.0),
        range: 90.0,
        inner_angle: INNER * wide,
        outer_angle: OUTER * wide,
        shadow_maps_enabled: true,
        ..default()
    };
    (
        Transform::from_translation(from).looking_at(end, Vec3::Y),
        light,
    )
}
