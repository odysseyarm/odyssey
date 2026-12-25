//! The rooms before the jailer, and what they share with the tunnels of the sewer: creatures, prizes,
//! and doors. `run` has the rules.

use std::f32::consts::FRAC_PI_2;

use bevy::camera::visibility::RenderLayers;
use bevy::gltf::Gltf;
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;

use super::hurtbox::Hurtbox;
use super::run::{Aimed, COLUMN, Event, Kind, Run, Site, Stage, Theme};
use super::sounds::Bank;
use super::{
    BACK, Body, FLOOR, LAYER, Models, Pieces, Place, Pose, Target, assemble, furnish, placed,
    props, sewer,
};
use crate::game::Screen;
use crate::players::Hub;
use crate::settings::Settings;
use crate::ui::{Popup, tag};
use crate::window::{Eye, screen_point};

/// Depth at which a pedestal and its prize are below the floor.
const BURIED: f32 = 1.5;
/// Lumens of the light that the stone near the glass throws back. The other lights are behind the
/// prizes, and would leave their front dark.
const GLOW: f32 = 180_000.0;

/// What carries the three prizes.
struct Stand {
    piece: &'static str,
    /// Meters between two of them, and from the glass.
    apart: f32,
    away: f32,
    /// Its place above the floor, and the place of the prize above that.
    base: f32,
    top: f32,
    /// Half the width of the part that takes a shot.
    half: f32,
}

/// The lights of a clear room.
struct Lamp {
    lumens: f32,
    /// Above the origin of the part that glows.
    up: f32,
    color: Color,
    glow: Color,
}

impl Site {
    const fn stand(self) -> Stand {
        match self {
            Self::Dungeon => Stand {
                piece: "pedestal",
                apart: 1.5,
                away: 5.0,
                base: 0.0,
                top: 0.93,
                half: 0.4,
            },
            // It floats, with its top above the lower edge of the screen.
            Self::Sewer => Stand {
                piece: "barrel",
                apart: 0.8,
                away: 3.6,
                base: sewer::WATER - 0.3,
                top: 0.84,
                half: 0.36,
            },
        }
    }

    const fn lamp(self) -> Lamp {
        match self {
            Self::Dungeon => Lamp {
                lumens: 90_000.0,
                up: 0.0,
                color: Color::srgb(1.0, 0.6, 0.3),
                glow: Color::srgb(1.0, 0.75, 0.5),
            },
            Self::Sewer => Lamp {
                lumens: 35_000.0,
                up: 0.6,
                color: Color::srgb(0.6, 1.0, 0.85),
                glow: Color::srgb(1.0, 0.98, 0.92),
            },
        }
    }

    const fn back(self) -> f32 {
        match self {
            Self::Dungeon => BACK,
            Self::Sewer => sewer::BACK,
        }
    }
}

/// Something that the rules decided, and where on the screen and in the room.
#[derive(Message)]
pub(super) struct Passed {
    pub(super) event: Event,
    pub(super) shot: Option<(Vec2, Vec3)>,
}

/// The index of a creature in the run.
#[derive(Component)]
pub(super) struct Lives(pub(super) usize);

/// Its place above the floor when it is up.
#[derive(Component)]
pub(super) struct Pedestal(f32);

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
pub(super) struct Hinged(usize);

/// The parts of a lamp that show when it is lit.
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
    let apart = match (run.doors.len(), run.site) {
        (1, _) => 0.0,
        (_, Site::Dungeon) => 4.0,
        (_, Site::Sewer) => sewer::OUTLET,
    };
    let places = [-apart, apart].into_iter().enumerate();
    places.take(run.doors.len())
}

/// Lets players shoot a door.
pub(super) fn aim_at_doors(commands: &mut Commands, place: Entity, run: &Run) {
    let (up, half) = match run.site {
        Site::Dungeon => (1.25, Vec3::new(1.0, 1.25, 0.3)),
        Site::Sewer => (0.9, Vec3::new(0.9, 0.9, 0.3)),
    };
    for (index, x) in doors(run) {
        commands.spawn((
            ChildOf(place),
            Hurtbox::block(),
            Target::Room(Aimed::Door(index)),
            Transform::from_xyz(x, up, -run.site.back()).with_scale(half),
        ));
    }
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
        // A small room behind the door, so that a beam does not end in nothing.
        let behind = at - Vec3::Z * 2.0;
        pieces.put(place, "floor", behind, 0.0);
        pieces.put(place, "ceiling", behind + Vec3::Y * 3.2, 0.0);
        pieces.put(place, "wall", at - Vec3::Z * 4.0, 0.0);
        pieces.put(place, "wall", behind - Vec3::X * 2.0, 1.0);
        pieces.put(place, "wall", behind + Vec3::X * 2.0, -1.0);
    }
    aim_at_doors(pieces.commands, place, run);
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
    props::arrange(pieces, place, run);
}

/// Loose things in a room: the piece, its place, and its turn in quarters.
pub(super) fn furniture(run: &Run) -> Vec<(&'static str, Vec3, f32)> {
    // The things at the far wall stand beside the only door, or between the two. The others show
    // when a player leans.
    let wall = |x: f32| {
        let aside = if run.doors.len() == 1 { -3.9 } else { 0.0 };
        Vec3::new(x + aside, 0.0, -11.55)
    };
    match run.theme {
        Theme::Nest => vec![
            ("bones", Vec3::new(-3.9, 0.0, -7.4), 0.3),
            ("bones", Vec3::new(4.0, 0.0, -8.0), 1.4),
        ],
        Theme::Cellar => vec![
            ("barrel", wall(-0.38), 0.0),
            ("crate", wall(0.4), 0.05),
            ("barrel", Vec3::new(-3.9, 0.0, -7.2), 0.0),
            ("barrel", Vec3::new(-4.4, 0.0, -7.9), 0.7),
            ("crate", Vec3::new(4.0, 0.0, -7.5), 0.2),
            ("crate", Vec3::new(4.5, 0.0, -8.2), 0.5),
        ],
        Theme::Crypt => vec![
            ("sarcophagus", Vec3::new(-4.4, 0.0, -7.6), 0.1),
            ("sarcophagus", Vec3::new(4.4, 0.0, -7.6), -0.1),
        ],
        Theme::Treasury => vec![
            ("pot", wall(-0.62), 0.0),
            ("crate", wall(0.0), 0.0),
            ("pot", wall(0.6), 0.4),
            ("pot", Vec3::new(-3.9, 0.0, -7.4), 0.0),
            ("pot", Vec3::new(3.9, 0.0, -7.2), 0.6),
            ("crate", Vec3::new(4.5, 0.0, -7.9), 0.3),
        ],
        Theme::Warren | Theme::Swarm | Theme::Pool | Theme::Lair => Vec::new(),
    }
}

pub(super) fn hinge(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    hinged: Query<&Hinged>,
    children: Query<&Children>,
    parts: Query<(&Name, &Transform)>,
) {
    let door = hinged.get(ready.entity).map_or(0, |hinged| hinged.0);
    for part in children.iter_descendants(ready.entity) {
        let Ok((name, shut)) = parts.get(part) else {
            continue;
        };
        let (door, turns, rises) = match name.as_str() {
            "door.leaf_left" => (door, 1.75, 0.0),
            "door.leaf_right" => (door, -1.75, 0.0),
            "gate.gate" => (door, 0.0, 2.5),
            // The grates open toward the player, because the pipe behind them is round.
            "end.grate_0" | "fork.grate_0" => (0, -1.5, 0.0),
            "fork.grate_1" => (1, 1.5, 0.0),
            _ => continue,
        };
        commands.entity(part).insert(Leaf {
            door,
            shut: *shut,
            turns,
            rises,
        });
    }
}

pub(super) fn kindle(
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
            Ok("brazier.flame" | "fungus.glow") => {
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
        let turn = Quat::from_rotation_y(creature.yaw()) * Quat::from_rotation_z(creature.roll());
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
            // `effects` answers a shot at the water.
            Event::Missed if run.site == Site::Sewer && sewer::wets(end - floor) => (None, end),
            Event::Threatened(id) => {
                let creature = &run.creatures[id];
                (Some(creature.kind.call()), creature.at() + floor)
            }
            Event::Missed => (Some("stone_hit"), end),
            Event::Hurt(id) => (Some("flesh_hit"), run.creatures[id].at() + floor),
            Event::Cleared if run.site == Site::Sewer => (Some("worm_sink"), end),
            Event::Cleared => (Some("brazier_light"), end),
            Event::Broke { prop, .. } => (props::sound(&run, prop), end),
            Event::Took(_) | Event::Opened { .. } => (Some("prize"), end),
            Event::Chose(door) if run.doors[door].is_none() => (Some("gate_rise"), end),
            Event::Chose(_) => (Some("door_open"), end),
            _ => (None, end),
        };
        if let Some(sound) = sound {
            commands.spawn(placed(bank.get(sound), at, 1.0, volume));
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
            Event::Cleared | Event::Won => {
                let lamp = run.site.lamp();
                for (part, fire) in &fires {
                    let mut part = commands.entity(part);
                    match fire {
                        Fire::Coals => part.insert(Visibility::Inherited),
                        Fire::Flame => part.with_child((
                            RenderLayers::layer(LAYER),
                            PointLight {
                                color: lamp.color,
                                intensity: lamp.lumens,
                                range: 14.0,
                                ..default()
                            },
                            Transform::from_xyz(0.0, lamp.up, 0.0),
                        )),
                    };
                }
                commands.spawn((
                    ChildOf(*place),
                    RenderLayers::layer(LAYER),
                    PointLight {
                        color: lamp.glow,
                        intensity: GLOW,
                        range: 10.0,
                        ..default()
                    },
                    Transform::from_xyz(0.0, 2.6, -1.5),
                ));
                let kits = models.kits(run.site, &gltfs);
                if let Some(kits) = kits.filter(|_| *event == Event::Cleared) {
                    let mut pieces = Pieces {
                        commands: &mut commands,
                        kits,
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
                    let at = Vec3::new(x, 1.5, -run.site.back()) + floor;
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
            Event::Hit { points, .. }
            | Event::Opened { points, .. }
            | Event::Broke { points, .. } => format!("+{points}"),
            Event::Clang(_) => "Shield".into(),
            Event::Stopped { .. } => "Stopped!".into(),
            Event::Took(index) => run.prizes[index].sign().into(),
            _ => continue,
        };
        // A second note about the same shot goes below the first.
        let below = f32::from(u8::from(matches!(event, Event::Stopped { .. }))) * 0.05;
        let color = match *event {
            Event::Hit { by, .. }
            | Event::Opened { by, .. }
            | Event::Broke { by, .. }
            | Event::Stopped { by } => hub.color(by),
            _ => Color::WHITE,
        };
        commands.spawn(Popup::note(aim + Vec2::Y * below, note, color));
    }
}

/// Puts the prizes on pedestals below the floor.
fn offer(pieces: &mut Pieces, place: Entity, run: &Run) {
    let stand = run.site.stand();
    for (index, prize) in run.prizes.iter().enumerate() {
        let x = (index as f32 - 1.0) * stand.apart;
        let at = Vec3::new(x, stand.base - BURIED, -stand.away);
        let pedestal = pieces.commands.spawn((
            ChildOf(place),
            Pedestal(stand.base),
            Transform::from_translation(at),
            Visibility::default(),
        ));
        let pedestal = pedestal.id();
        pieces.put(pedestal, stand.piece, Vec3::ZERO, 0.0);
        let top = Vec3::Y * stand.top;
        pieces
            .put(pedestal, prize.piece(), top, 0.0)
            .insert(Offer(index));
        pieces.commands.spawn((
            ChildOf(pedestal),
            Hurtbox::block(),
            Target::Room(Aimed::Prize(index)),
            Transform::from_xyz(0.0, 0.7, 0.0).with_scale(Vec3::new(stand.half, 0.7, stand.half)),
        ));
        let at = Vec3::new(x, FLOOR + stand.base + stand.top + 0.75, -stand.away);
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
    place.translation = Vec3::new(-across * way, FLOOR, run.site.back() * way);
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
    settings: Res<Settings>,
    mut pedestals: Query<(&Pedestal, &mut Transform)>,
    mut offers: Query<&mut Transform, (With<Offer>, Without<Pedestal>)>,
) {
    for (Pedestal(base), mut at) in &mut pedestals {
        at.translation.y = base - BURIED * (1.0 - run.risen());
    }
    if settings.reduced_motion {
        return;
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
