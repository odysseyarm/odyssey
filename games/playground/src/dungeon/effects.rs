//! Rings and drops on the water of the sewer. They show where a worm is about to rise.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use bevy::camera::visibility::RenderLayers;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;

use super::rooms::Passed;
use super::run::{Act, Event, RIPPLE, Run};
use super::{LAYER, Place, Speaker, sewer};
use crate::dice::Dice;
use crate::settings::Settings;

const GRAVITY: f32 = 9.8;
/// Between the water and the rings, so that they do not flicker.
const ABOVE: f32 = 0.012;

/// The shapes that all rings and drops share.
#[derive(Resource)]
pub(super) struct Shapes {
    ring: Handle<Mesh>,
    drop: Handle<Mesh>,
    water: Handle<StandardMaterial>,
}

impl FromWorld for Shapes {
    fn from_world(world: &mut World) -> Self {
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        let ring = meshes.add(Annulus::new(0.91, 1.0));
        let drop = meshes.add(Sphere::new(1.0).mesh().uv(8, 6));
        let water = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgb(0.72, 0.82, 0.76),
                perceptual_roughness: 0.15,
                ..default()
            });
        Self { ring, drop, water }
    }
}

impl Shapes {
    pub(super) fn samples(
        &self,
        materials: &mut Assets<StandardMaterial>,
    ) -> [(Mesh3d, MeshMaterial3d<StandardMaterial>); 2] {
        [
            (self.ring.clone(), materials.add(foam(1.0))),
            (self.drop.clone(), self.water.clone()),
        ]
        .map(|(mesh, material)| (Mesh3d(mesh), MeshMaterial3d(material)))
    }
}

/// Foam that widens on the water, and fades.
#[derive(Component)]
pub(super) struct Ring {
    /// Seconds since it appeared. It waits while this is negative.
    age: f32,
    life: f32,
    radius: [f32; 2],
    strength: f32,
}

/// A drop in the air, with its velocity.
#[derive(Component)]
pub(super) struct Drop(Vec3);

/// Light of the foam in nits. A ripple has to show outside the beams too.
const FOAM: f32 = 14.0;

fn foam(strength: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::srgb(0.75, 0.9, 0.84).with_alpha(0.6 * strength),
        emissive: LinearRgba::rgb(0.55, 1.0, 0.85) * (FOAM * strength),
        alpha_mode: AlphaMode::Blend,
        perceptual_roughness: 0.6,
        ..default()
    }
}

pub(super) fn splash(
    mut commands: Commands,
    mut passed: MessageReader<Passed>,
    time: Res<Time>,
    run: Res<Run>,
    speaker: Speaker,
    settings: Res<Settings>,
    shapes: Res<Shapes>,
    place: Single<(Entity, &Transform), With<Place>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let (place, room) = *place;
    let now = time.elapsed_secs();
    for Passed { event, shot } in passed.read() {
        let worm = |id: usize| {
            let creature = &run.room.creatures[id];
            Some((creature.pool()?, creature.kind.scale()))
        };
        // The place on the water, the size, whether something breaks the surface, and the sound.
        let stirred = match *event {
            Event::Rippled(id) => worm(id).map(|(at, size)| (at, size, false, Some("ripple"))),
            // It rises with the sound of its clip.
            Event::Splashed(id) => worm(id).map(|(at, size)| {
                let sinks = run.room.creatures[id].act == Act::Diving;
                (at, size, true, sinks.then_some("worm_sink"))
            }),
            Event::Killed(id) => worm(id).map(|(at, size)| (at, size, true, None)),
            Event::Missed => shot.and_then(|(_, end)| {
                let at = end - room.translation;
                sewer::wets(at).then_some((at.with_y(sewer::WATER), 0.4, true, Some("water_hit")))
            }),
            _ => None,
        };
        let Some((at, size, breaks, sound)) = stirred else {
            continue;
        };
        if let Some(sound) = sound {
            speaker.play(&mut commands, sound, at + room.translation);
        }
        let ring = |delay: f32, life: f32, radius: [f32; 2], strength: f32| Ring {
            age: -delay,
            life,
            radius: radius.map(|radius| radius * size),
            strength,
        };
        let rings = match (breaks, settings.reduced_motion) {
            // One that stays in place.
            (false, true) => vec![ring(0.0, RIPPLE * 1.2, [0.42; 2], 1.0)],
            (true, true) => vec![ring(0.0, 0.7, [0.5; 2], 0.8)],
            (false, false) => (0..5)
                .map(|n| ring(n as f32 * 0.2, 0.75, [0.06, 0.62], 1.0))
                .collect(),
            (true, false) => vec![
                ring(0.0, 0.6, [0.2, 0.85], 1.0),
                ring(0.12, 0.8, [0.15, 1.05], 0.7),
                ring(0.3, 0.9, [0.1, 1.2], 0.4),
            ],
        };
        for ring in rings {
            commands.spawn((
                ChildOf(place),
                ring,
                RenderLayers::layer(LAYER),
                NotShadowCaster,
                Mesh3d(shapes.ring.clone()),
                MeshMaterial3d(materials.add(foam(0.0))),
                Transform::from_translation(at + Vec3::Y * ABOVE)
                    .with_rotation(Quat::from_rotation_x(-FRAC_PI_2))
                    .with_scale(Vec3::ZERO),
            ));
        }
        if settings.reduced_motion {
            continue;
        }
        let mut dice = Dice::new((now * 1000.0) as u32);
        let mut between = |low: f32, high: f32| low + (high - low) * dice.unit();
        let (count, out, up) = if breaks {
            (28, [0.4, 1.7], [1.8, 4.2])
        } else {
            // Bubbles that burst.
            (12, [0.05, 0.4], [0.5, 1.3])
        };
        for _ in 0..count {
            let (sin, cos) = between(0.0, TAU).sin_cos();
            let away = Vec3::new(cos, 0.0, sin);
            let speed = size.sqrt();
            let velocity = away * between(out[0], out[1]) + Vec3::Y * between(up[0], up[1]);
            commands.spawn((
                ChildOf(place),
                Drop(velocity * speed),
                RenderLayers::layer(LAYER),
                NotShadowCaster,
                Mesh3d(shapes.drop.clone()),
                MeshMaterial3d(shapes.water.clone()),
                Transform::from_translation(at + away * between(0.05, 0.25) * size)
                    .with_scale(Vec3::splat(between(0.012, 0.034) * speed)),
            ));
        }
    }
}

pub(super) fn drift(
    mut commands: Commands,
    time: Res<Time>,
    mut rings: Query<
        (
            Entity,
            &mut Ring,
            &mut Transform,
            &MeshMaterial3d<StandardMaterial>,
        ),
        Without<Drop>,
    >,
    mut drops: Query<(Entity, &mut Drop, &mut Transform)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let seconds = time.delta_secs();
    for (entity, mut ring, mut at, material) in &mut rings {
        ring.age += seconds;
        let share = ring.age / ring.life;
        if share >= 1.0 {
            commands.entity(entity).despawn();
            continue;
        }
        if share < 0.0 {
            continue;
        }
        let [from, to] = ring.radius;
        at.scale = Vec3::splat(from + (to - from) * (share * FRAC_PI_2).sin());
        if let Some(mut material) = materials.get_mut(material) {
            *material = foam((share.sqrt() * PI).sin() * ring.strength);
        }
    }
    for (entity, mut drop, mut at) in &mut drops {
        drop.0.y -= GRAVITY * seconds;
        at.translation += drop.0 * seconds;
        if at.translation.y < sewer::WATER {
            commands.entity(entity).despawn();
        }
    }
}
