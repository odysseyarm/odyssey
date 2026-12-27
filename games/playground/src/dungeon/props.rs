//! The loose things in a room. Barrels, crates, and pots break when they are shot.

use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::gltf::Gltf;
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;

use super::hurtbox::Hurtbox;
use super::rooms::Passed;
use super::run::{Aimed, Event, Run, Site};
use super::{Loose, Models, Pieces, Place, Target, rooms, sewer};

/// How a thing breaks.
struct Frail {
    /// Half its size.
    half: Vec3,
    /// The scene with its broken parts.
    parts: &'static str,
    sound: &'static str,
}

fn frail(name: &str) -> Option<Frail> {
    let (half, parts, sound) = match name {
        "barrel" => (Vec3::new(0.34, 0.43, 0.34), "splinters", "wood_break"),
        "crate" => (Vec3::new(0.36, 0.34, 0.36), "splinters", "wood_break"),
        "pot" => (Vec3::new(0.23, 0.25, 0.23), "shards", "pot_break"),
        _ => return None,
    };
    Some(Frail { half, parts, sound })
}

/// The index of a thing in the furniture of the room.
#[derive(Component)]
pub(super) struct Prop(usize);

fn furniture(run: &Run) -> Vec<(&'static str, Vec3, f32)> {
    match run.site {
        Site::Dungeon => rooms::furniture(run),
        Site::Sewer => sewer::furniture(run),
    }
}

pub(super) fn arrange(pieces: &mut Pieces, place: Entity, run: &Run) {
    for (index, (name, at, quarters)) in furniture(run).into_iter().enumerate() {
        pieces.put(place, name, at, quarters).insert(Prop(index));
        if let Some(Frail { half, .. }) = frail(name) {
            pieces.commands.spawn((
                ChildOf(place),
                Prop(index),
                Hurtbox::block(),
                Target::Room(Aimed::Prop(index)),
                Transform::from_translation(at + Vec3::Y * half.y)
                    .with_rotation(Quat::from_rotation_y(quarters * FRAC_PI_2))
                    .with_scale(half),
            ));
        }
    }
}

pub(super) fn sound(run: &Run, prop: usize) -> Option<&'static str> {
    Some(frail(furniture(run)[prop].0)?.sound)
}

/// Replaces what was shot with its broken parts.
pub(super) fn smash(
    mut commands: Commands,
    mut passed: MessageReader<Passed>,
    run: Res<Run>,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    place: Single<Entity, With<Place>>,
    props: Query<(Entity, &Prop)>,
) {
    for Passed { event, .. } in passed.read() {
        let Event::Broke { prop, .. } = *event else {
            continue;
        };
        for (thing, _) in props.iter().filter(|(_, Prop(index))| *index == prop) {
            commands.entity(thing).despawn();
        }
        let (name, at, quarters) = furniture(&run)[prop];
        if let (Some(frail), Some(kits)) = (frail(name), models.kits(run.site, &gltfs)) {
            let mut pieces = Pieces {
                commands: &mut commands,
                kits,
            };
            pieces
                .put(*place, frail.parts, at, quarters)
                .observe(scatter);
        }
    }
}

fn scatter(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    children: Query<&Children>,
    parts: Query<(&Name, &Transform), Without<Mesh3d>>,
) {
    let parts = children
        .iter_descendants(ready.entity)
        .filter_map(|part| Some((part, parts.get(part).ok()?)))
        .filter(|(_, (name, _))| name.contains(".splinter_") || name.contains(".shard_"));
    for (index, (part, (_, at))) in parts.enumerate() {
        let out = Vec3::new(at.translation.x, 0.0, at.translation.z).normalize_or(Vec3::Z);
        // Different for every part, and the same for every barrel.
        let vary = (index as f32 * 2.4 % TAU).sin();
        commands.entity(part).insert(Loose {
            velocity: out * (0.75 + 0.25 * vary) + Vec3::Y * (1.7 + 0.8 * vary),
            // Tips it over in the direction in which it flies.
            spin: Vec3::Y.cross(out) * (3.6 + vary) + Vec3::Y * 2.0 * vary,
            radius: 0.03,
            floor: 0.0,
            tips: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::rooms::tests::{app, build};
    use super::*;

    #[test]
    fn what_breaks_falls_into_parts() {
        for site in [Site::Dungeon, Site::Sewer] {
            for name in ["barrel", "crate", "pot"] {
                let (mut app, kits) = app(site);
                let parts = frail(name).unwrap().parts;
                build(&mut app, &kits, |pieces, place| {
                    let mut broken = pieces.put(place, parts, Vec3::ZERO, 0.0);
                    broken.observe(scatter);
                });
                let world = app.world_mut();
                let loose = world.query::<&Loose>().iter(world).count();
                assert!(loose > 3, "{loose} parts of a {name} in {site:?}");
            }
        }
    }
}
