//! The gun lights. Everyone who aims in a dark place has one.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::beam::beam;
use crate::game::Screen;
use crate::players::Shooter;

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
    for (entity, flashlight, mut at, mut light) in lights {
        let index = ends
            .iter()
            .position(|(shooter, _)| *shooter == flashlight.0);
        let Some(index) = index else {
            commands.entity(entity).despawn();
            continue;
        };
        (*at, *light) = beam(eye, ends.swap_remove(index).1, wide);
    }
    for (shooter, end) in ends {
        commands.spawn((
            Flashlight(shooter),
            DespawnOnExit(screen),
            RenderLayers::layer(layer),
            beam(eye, end, wide),
        ));
    }
}
