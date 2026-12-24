//! The gun lights. Everyone who aims in a dark place has one.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::game::Screen;
use crate::players::Shooter;

/// Position from the eye, in meters.
const AT: Vec3 = Vec3::new(0.1, -0.15, -0.2);
const LUMENS: f32 = 480_000.0;
/// Up to here a flashlight has its normal brightness. Beyond, it grows with the distance, so that
/// the far wall stays visible.
const FULL: f32 = 3.0;
/// Radians between the middle of a beam and the edges of its bright part and of the whole.
const INNER: f32 = 0.07;
const OUTER: f32 = 0.21;

#[derive(Component)]
pub(crate) struct Flashlight(Shooter);

pub(crate) type Flashlights<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Flashlight,
        &'static mut Transform,
        &'static mut SpotLight,
    ),
>;

/// Points a light from beside the eye at the end of every aim, and removes the other lights. `wide`
/// multiplies the angle of the beams.
pub(crate) fn shine(
    commands: &mut Commands,
    lights: &mut Flashlights,
    eye: Vec3,
    mut ends: Vec<(Shooter, Vec3)>,
    wide: f32,
    layer: usize,
    screen: Screen,
) {
    let from = eye + AT;
    let beam = |end: Vec3| {
        let at = Transform::from_translation(from).looking_at(end, Vec3::Y);
        (at, LUMENS * (from.distance(end) / FULL).max(1.0))
    };
    for (entity, flashlight, mut at, mut light) in lights {
        let index = ends
            .iter()
            .position(|(shooter, _)| *shooter == flashlight.0);
        let Some(index) = index else {
            commands.entity(entity).despawn();
            continue;
        };
        (*at, light.intensity) = beam(ends.swap_remove(index).1);
        (light.inner_angle, light.outer_angle) = (INNER * wide, OUTER * wide);
    }
    for (shooter, end) in ends {
        let (at, intensity) = beam(end);
        commands.spawn((
            Flashlight(shooter),
            DespawnOnExit(screen),
            RenderLayers::layer(layer),
            SpotLight {
                intensity,
                color: Color::srgb(0.95, 0.97, 1.0),
                range: 90.0,
                inner_angle: INNER * wide,
                outer_angle: OUTER * wide,
                shadow_maps_enabled: true,
                ..default()
            },
            at,
        ));
    }
}
