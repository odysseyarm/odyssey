//! The rooms before the jailer: their furniture, creatures, prizes, and doors. `run` has the rules.

use std::f32::consts::FRAC_PI_2;

use bevy::camera::visibility::RenderLayers;
use bevy::gltf::Gltf;
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;

use super::hurtbox::Hurtbox;
use super::run::{Aimed, COLUMN, Event, Kind, Run, Stage, Theme};
use super::sounds::{self, Bank};
use super::{BACK, Body, FLOOR, LAYER, Models, Pieces, Place, Pose, Target, assemble, furnish};
use crate::game::Screen;
use crate::players::Hub;
use crate::settings::Settings;
use crate::ui::{Popup, tag};
use crate::window::{Eye, screen_point};

/// Places of the pedestals.
const PEDESTALS: [f32; 3] = [-1.5, 0.0, 1.5];
const PEDESTAL_AWAY: f32 = 5.0;
/// The top of a pedestal, and the depth at which its prize is below the floor too.
const TOP: f32 = 0.93;
const BURIED: f32 = 1.5;
/// Lumens of a lit brazier. Two of them show the whole room.
const FIRE: f32 = 90_000.0;
/// Lumens of the light that the stone near the glass throws back. The braziers are behind the
/// prizes, and would leave their front dark.
const GLOW: f32 = 180_000.0;

/// Something that the rules decided, and where on the screen and in the room.
#[derive(Message)]
pub(super) struct Passed {
    pub(super) event: Event,
    pub(super) shot: Option<(Vec2, Vec3)>,
}

/// The index of a creature in the run.
#[derive(Component)]
pub(super) struct Lives(pub(super) usize);

#[derive(Component)]
pub(super) struct Pedestal;

#[derive(Component)]
pub(super) struct Offer(usize);

/// A part of a door that moves when players choose it.
#[derive(Component)]
pub(super) struct Leaf {
    door: usize,
    shut: Transform,
    /// Radians that it turns, or meters that it rises.
    turns: f32,
    rises: f32,
}

#[derive(Component)]
struct Hinged(usize);

/// The parts of a brazier that show when it is lit.
#[derive(Component)]
pub(super) enum Fire {
    Coals,
    Flame,
}

/// A sign at a place in the room.
#[derive(Component)]
pub(super) struct Tag(Vec3);

/// The middle of each door in the far wall.
fn doors(run: &Run) -> impl Iterator<Item = (usize, f32)> {
    let places: &[f32] = if run.doors.len() == 1 {
        &[0.0]
    } else {
        &[-4.0, 4.0]
    };
    places.iter().copied().enumerate()
}

pub(super) fn fill(pieces: &mut Pieces, place: Entity, run: &Run) {
    for (side, quarters) in [(-6.0, 1.0), (6.0, -1.0)] {
        for away in [-2.0, 2.0, 6.0, 10.0] {
            let name = if away > 5.0 && away < 7.0 {
                "niche"
            } else {
                "wall"
            };
            pieces.put(place, name, Vec3::new(side, 0.0, -away), quarters);
        }
    }
    for x in [-4.0, 0.0, 4.0] {
        if doors(run).all(|(_, door)| (door - x).abs() > 1.0) {
            pieces.put(place, "wall", Vec3::new(x, 0.0, -BACK), 0.0);
            pieces.put(place, "banner", Vec3::new(x, 2.8, -BACK), 0.0);
        }
    }
    for (index, x) in doors(run) {
        let at = Vec3::new(x, 0.0, -BACK);
        let jailer = run.doors[index].is_none();
        pieces.put(place, "doorway", at, 0.0);
        pieces
            .put(place, if jailer { "gate" } else { "door" }, at, 0.0)
            .insert(Hinged(index))
            .observe(hinge);
        pieces.commands.spawn((
            ChildOf(place),
            Hurtbox::block(),
            Target::Room(Aimed::Door(index)),
            Transform::from_translation(at + Vec3::Y * 1.25).with_scale(Vec3::new(1.0, 1.25, 0.3)),
        ));
        // A small room behind the door, so that a beam does not end in nothing.
        let behind = at - Vec3::Z * 2.0;
        pieces.put(place, "floor", behind, 0.0);
        pieces.put(place, "ceiling", behind + Vec3::Y * 3.2, 0.0);
        pieces.put(place, "wall", at - Vec3::Z * 4.0, 0.0);
        pieces.put(place, "wall", behind - Vec3::X * 2.0, 1.0);
        pieces.put(place, "wall", behind + Vec3::X * 2.0, -1.0);
    }
    let columns = [(2.9, 5.0), (run.columns, COLUMN)];
    for (x, away) in columns
        .into_iter()
        .flat_map(|(x, away)| [(-x, away), (x, away)])
    {
        pieces.put(place, "column", Vec3::new(x, 0.0, -away), 0.0);
    }
    for x in [-2.3, 2.3] {
        pieces
            .put(place, "brazier", Vec3::new(x, 0.0, -11.4), 0.0)
            .observe(kindle);
    }
    let furniture: &[(&str, Vec3, f32)] = match run.theme {
        Theme::Nest => &[
            ("bones", Vec3::new(-3.9, 0.0, -7.4), 0.3),
            ("bones", Vec3::new(4.0, 0.0, -8.0), 1.4),
        ],
        Theme::Cellar => &[
            ("barrel", Vec3::new(-3.9, 0.0, -7.2), 0.0),
            ("barrel", Vec3::new(-4.4, 0.0, -7.9), 0.7),
            ("crate", Vec3::new(4.0, 0.0, -7.5), 0.2),
            ("crate", Vec3::new(4.5, 0.0, -8.2), 0.5),
        ],
        Theme::Crypt => &[
            ("sarcophagus", Vec3::new(-4.4, 0.0, -7.6), 0.1),
            ("sarcophagus", Vec3::new(4.4, 0.0, -7.6), -0.1),
        ],
        Theme::Treasury => &[
            ("pot", Vec3::new(-3.9, 0.0, -7.4), 0.0),
            ("pot", Vec3::new(3.9, 0.0, -7.2), 0.6),
            ("crate", Vec3::new(4.5, 0.0, -7.9), 0.3),
        ],
    };
    for (name, at, quarters) in furniture {
        pieces.put(place, name, *at, *quarters);
    }
}

fn hinge(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    hinged: Query<&Hinged>,
    children: Query<&Children>,
    parts: Query<(&Name, &Transform)>,
) {
    let Ok(Hinged(door)) = hinged.get(ready.entity) else {
        return;
    };
    for part in children.iter_descendants(ready.entity) {
        let Ok((name, shut)) = parts.get(part) else {
            continue;
        };
        let (turns, rises) = match name.as_str() {
            "door.leaf_left" => (1.75, 0.0),
            "door.leaf_right" => (-1.75, 0.0),
            "gate.gate" => (0.0, 2.5),
            _ => continue,
        };
        commands.entity(part).insert(Leaf {
            door: *door,
            shut: *shut,
            turns,
            rises,
        });
    }
}

fn kindle(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    children: Query<&Children>,
    names: Query<&Name>,
) {
    for part in children.iter_descendants(ready.entity) {
        match names.get(part).map(Name::as_str) {
            Ok("brazier.coals") => {
                commands
                    .entity(part)
                    .insert((Fire::Coals, Visibility::Hidden));
            }
            Ok("brazier.flame") => {
                commands.entity(part).insert(Fire::Flame);
            }
            _ => {}
        }
    }
}

/// Gives every creature of the run a body, and moves it.
pub(super) fn follow(
    mut commands: Commands,
    run: Res<Run>,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    place: Single<(Entity, &Place)>,
    mut bodies: Query<(Entity, &Lives, &mut Transform, &mut Pose)>,
) {
    let (place, Place(room)) = *place;
    if *room != run.room {
        return;
    }
    let pose = |id: usize| {
        let creature = &run.creatures[id];
        let (clip, skipped, repeats) = creature.clip();
        let at = creature.at();
        let toward = f32::atan2(-at.x, crate::rules::DESIGN_EYE.z - at.z);
        let turn = Quat::from_rotation_y(toward) * Quat::from_rotation_z(creature.roll());
        let at = Transform::from_translation(at)
            .with_rotation(turn)
            .with_scale(Vec3::splat(creature.kind.scale()));
        let turn = creature.turn;
        (
            at,
            Pose {
                turn,
                clip,
                skipped,
                repeats,
            },
        )
    };
    let mut missing: Vec<_> = (0..run.creatures.len()).collect();
    missing.retain(|id| !run.creatures[*id].gone());
    for (entity, Lives(id), mut at, mut posed) in &mut bodies {
        missing.retain(|other| other != id);
        if run.creatures[*id].gone() {
            commands.entity(entity).despawn();
        } else {
            (*at, *posed) = pose(*id);
        }
    }
    for id in missing {
        let file = run.creatures[id].kind.file();
        let Some(gltf) = gltfs.get(models.get(file)) else {
            continue;
        };
        commands
            .spawn((
                ChildOf(place),
                Lives(id),
                Body::new(file),
                pose(id),
                WorldAssetRoot(gltf.scenes[0].clone()),
            ))
            .observe(furnish)
            .observe(assemble);
    }
}

/// Shows and plays what the rules decided.
pub(super) fn respond(
    mut commands: Commands,
    mut passed: MessageReader<Passed>,
    run: Res<Run>,
    bank: Res<Bank>,
    hub: Res<Hub>,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    settings: Res<Settings>,
    place: Single<Entity, With<Place>>,
    bodies: Query<(Entity, &Lives)>,
    hurtboxes: Query<(), With<Hurtbox>>,
    offers: Query<(Entity, &Offer)>,
    fires: Query<(Entity, &Fire)>,
    tags: Query<Entity, With<Tag>>,
    children: Query<&Children>,
    mut next: ResMut<NextState<Screen>>,
) {
    let volume = settings.volume as f32 / 100.0;
    let floor = Vec3::Y * FLOOR;
    for Passed { event, shot } in passed.read() {
        let far = Vec3::new(0.0, FLOOR + 1.0, -8.0);
        let (aim, end) = shot.unwrap_or((Vec2::splat(0.5), far));
        let (sound, at) = match *event {
            Event::Hit { id, .. } => {
                let sound = match run.creatures[id].kind {
                    Kind::Skeleton => "bones_step",
                    Kind::Mimic => "wood_break",
                    _ => "flesh_hit",
                };
                (Some(sound), end)
            }
            Event::Clang(_) => (Some("shield_hit"), end),
            Event::Missed => (Some("stone_hit"), end),
            Event::Hurt(id) => (Some("flesh_hit"), run.creatures[id].at() + floor),
            Event::Cleared => (Some("brazier_light"), end),
            Event::Took(_) | Event::Opened { .. } => (Some("prize"), end),
            Event::Chose(door) if run.doors[door].is_none() => (Some("gate_rise"), end),
            Event::Chose(_) => (Some("door_open"), end),
            _ => (None, end),
        };
        if let Some(sound) = sound {
            commands.spawn(sounds::placed(bank.get(sound), at, 1.0, volume));
        }
        match *event {
            Event::Killed(id) => {
                let body = bodies.iter().find(|(_, lives)| lives.0 == id);
                let parts = body.into_iter();
                let parts = parts.flat_map(|(body, _)| children.iter_descendants(body));
                for part in parts.filter(|part| hurtboxes.contains(*part)) {
                    commands.entity(part).despawn();
                }
            }
            Event::Cleared => {
                for (part, fire) in &fires {
                    let mut part = commands.entity(part);
                    match fire {
                        Fire::Coals => part.insert(Visibility::Inherited),
                        Fire::Flame => part.with_child((
                            RenderLayers::layer(LAYER),
                            PointLight {
                                color: Color::srgb(1.0, 0.6, 0.3),
                                intensity: FIRE,
                                range: 14.0,
                                ..default()
                            },
                        )),
                    };
                }
                commands.spawn((
                    ChildOf(*place),
                    RenderLayers::layer(LAYER),
                    PointLight {
                        color: Color::srgb(1.0, 0.75, 0.5),
                        intensity: GLOW,
                        range: 10.0,
                        ..default()
                    },
                    Transform::from_xyz(0.0, 2.6, -1.5),
                ));
                if let Some(kit) = gltfs.get(models.get("dungeon")) {
                    let mut pieces = Pieces {
                        commands: &mut commands,
                        kit,
                    };
                    offer(&mut pieces, *place, &run);
                }
            }
            Event::Took(index) => {
                for (offer, _) in offers.iter().filter(|(_, offer)| offer.0 == index) {
                    commands.entity(offer).despawn();
                }
                for tag in &tags {
                    commands.entity(tag).despawn();
                }
                for (index, x) in doors(&run) {
                    let sign = run.doors[index].map_or("The jailer", Theme::sign);
                    let at = Vec3::new(x, 1.5, -BACK) + floor;
                    commands.spawn((DespawnOnExit(Screen::Dungeon), Tag(at), tag(sign)));
                }
            }
            Event::Chose(_) => {
                for tag in &tags {
                    commands.entity(tag).despawn();
                }
            }
            Event::Finished => next.set(Screen::Results),
            _ => {}
        }
        let note = match *event {
            Event::Hit { points, .. } | Event::Opened { points, .. } => format!("+{points}"),
            Event::Clang(_) => "Shield".into(),
            Event::Stopped { .. } => "Stopped!".into(),
            Event::Took(index) => run.prizes[index].sign().into(),
            _ => continue,
        };
        // A second note about the same shot goes below the first.
        let below = f32::from(u8::from(matches!(event, Event::Stopped { .. }))) * 0.05;
        let color = match *event {
            Event::Hit { by, .. } | Event::Opened { by, .. } | Event::Stopped { by } => {
                hub.color(by)
            }
            _ => Color::WHITE,
        };
        commands.spawn(Popup::note(aim + Vec2::Y * below, note, color));
    }
}

/// Puts the prizes on pedestals below the floor.
fn offer(pieces: &mut Pieces, place: Entity, run: &Run) {
    for (index, (prize, x)) in run.prizes.iter().zip(PEDESTALS).enumerate() {
        let at = Vec3::new(x, -BURIED, -PEDESTAL_AWAY);
        let pedestal = pieces.commands.spawn((
            ChildOf(place),
            Pedestal,
            Transform::from_translation(at),
            Visibility::default(),
        ));
        let pedestal = pedestal.id();
        pieces.put(pedestal, "pedestal", Vec3::ZERO, 0.0);
        let top = Vec3::Y * TOP;
        pieces
            .put(pedestal, prize.piece(), top, 0.0)
            .insert(Offer(index));
        pieces.commands.spawn((
            ChildOf(pedestal),
            Hurtbox::block(),
            Target::Room(Aimed::Prize(index)),
            Transform::from_xyz(0.0, 0.7, 0.0).with_scale(Vec3::new(0.4, 0.7, 0.4)),
        ));
        let at = Vec3::new(x, FLOOR + TOP + 0.75, -PEDESTAL_AWAY);
        pieces
            .commands
            .spawn((DespawnOnExit(Screen::Dungeon), Tag(at), tag(prize.sign())));
    }
}

/// Brings the chosen door to the player. The room moves on a straight line, and never turns.
pub(super) fn glide(
    run: Res<Run>,
    settings: Res<Settings>,
    mut place: Single<&mut Transform, With<Place>>,
) {
    let Stage::Leaving(chosen) = run.stage else {
        return;
    };
    let way = if settings.reduced_motion {
        0.0
    } else {
        run.leaving().1
    };
    let door = doors(&run).find(|(index, _)| *index == chosen);
    let across = door.map_or(0.0, |(_, x)| x);
    place.translation = Vec3::new(-across * way, FLOOR, BACK * way);
}

pub(super) fn swing(run: Res<Run>, mut leaves: Query<(&Leaf, &mut Transform)>) {
    let Stage::Leaving(chosen) = run.stage else {
        return;
    };
    let open = run.leaving().0;
    for (leaf, mut at) in &mut leaves {
        if leaf.door == chosen {
            *at = leaf.shut;
            at.rotate_y(leaf.turns * open);
            at.translation.y += leaf.rises * open;
        }
    }
}

pub(super) fn raise(
    run: Res<Run>,
    time: Res<Time>,
    mut pedestals: Query<&mut Transform, With<Pedestal>>,
    mut offers: Query<&mut Transform, (With<Offer>, Without<Pedestal>)>,
) {
    for mut at in &mut pedestals {
        at.translation.y = -BURIED * (1.0 - run.risen());
    }
    for mut at in &mut offers {
        at.rotation = Quat::from_rotation_y((time.elapsed_secs() * FRAC_PI_2).sin() * 0.6);
    }
}

pub(super) fn place_tags(
    run: Res<Run>,
    eye: Res<Eye>,
    window: Single<&Window>,
    mut tags: Query<(&Tag, &mut Node, &mut Visibility)>,
) {
    let aspect = window.width() / window.height().max(1.0);
    for (Tag(at), mut node, mut visibility) in &mut tags {
        let at = screen_point(super::on_glass(&eye, *at), aspect);
        (node.left, node.top) = (percent(at.x * 100.0), percent(at.y * 100.0));
        visibility.set_if_neq(if run.offers() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}
