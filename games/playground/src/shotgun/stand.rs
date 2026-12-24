//! The scene of sporting clays: the traps, the clays and their pieces.

use bevy::camera::visibility::RenderLayers;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;

use super::clays::{CALL, Clays, DISC, Event, Phase, THICK, View};
use super::{beyond_glass, diagram, on_screen};
use crate::game::Screen;
use crate::players::{Hub, Shooter, Shot};
use crate::range::{FLOOR, LAYER};
use crate::scene::{self, Kit};
use crate::settings::Settings;
use crate::sound::Sound;
use crate::theme::{self, Fonts};
use crate::ui::Popup;
use crate::window::{Eye, WIDTH, glass_point};

/// Pieces of a broken clay.
const PIECES: u8 = 14;
/// Seconds they fly.
const FADE: f32 = 0.9;
/// Seconds of flight that the trail behind a clay covers.
const TRAIL: f32 = 0.12;
/// Turns per second of a clay.
const SPIN: f32 = 8.0;

#[derive(Resource)]
struct ClayKit {
    base: Handle<Mesh>,
    dome: Handle<Mesh>,
    block: Handle<Mesh>,
    dark: Handle<StandardMaterial>,
    bright: Handle<StandardMaterial>,
    metal: Handle<StandardMaterial>,
    trail: Handle<StandardMaterial>,
}

/// A clay in the air, by its number in the throw.
#[derive(Component)]
struct Disc(usize);

/// The trail behind a clay.
#[derive(Component)]
struct Trail(usize);

#[derive(Component)]
struct Trap;

/// A ring that closes around a trap until it throws.
#[derive(Component)]
struct CallRing(usize);

#[derive(Component)]
struct Piece {
    velocity: Vec3,
    turn: Vec3,
    age: f32,
}

pub(super) struct StandPlugin;

impl Plugin for StandPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup).add_systems(
            Update,
            (play, move_clays, draw_trails, close_rings, scatter_pieces)
                .chain()
                .run_if(in_state(Screen::Shotgun).and_then(resource_exists::<Clays>)),
        );
    }
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut skin = |color: Color, roughness: f32| {
        materials.add(StandardMaterial {
            base_color: color,
            perceptual_roughness: roughness,
            ..default()
        })
    };
    commands.insert_resource(ClayKit {
        base: meshes.add(Cylinder::new(DISC, THICK)),
        dome: meshes.add(Cylinder::new(DISC * 0.88, THICK)),
        block: meshes.add(Cuboid::from_length(1.0)),
        dark: skin(Color::srgb(0.02, 0.02, 0.025), 0.6),
        metal: skin(Color::srgb(0.12, 0.2, 0.16), 0.5),
        // Unlit, so that a clay far away stands out from the trees.
        bright: materials.add(StandardMaterial {
            base_color: Color::srgb(1.0, 0.08, 0.4),
            unlit: true,
            ..default()
        }),
        trail: materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 1.0, 1.0, 0.45),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        }),
    });
}

fn play(
    mut commands: Commands,
    mut round: ResMut<Clays>,
    time: Res<Time>,
    eye: Res<Eye>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    window: Single<&Window>,
    (fonts, kit, clay_kit): (Res<Fonts>, Res<Kit>, Res<ClayKit>),
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    old: Query<Entity, Or<(With<Trap>, With<CallRing>, With<diagram::Panel>)>>,
    panels: Query<Entity, With<diagram::Panel>>,
    discs: Query<(Entity, &Disc)>,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut next: ResMut<NextState<Screen>>,
) {
    // A minimized window can have no width, and its clays would never land.
    let aspect = (window.width() / window.height().max(1.0)).max(0.1);
    let from = eye.in_scene();
    let view = View {
        eye: from,
        half: Vec2::new(WIDTH, WIDTH / aspect) / 2.0 * eye.unit,
    };
    for event in round.advance(time.delta_secs(), &view, &hub.present(&settings)) {
        match event {
            Event::Called => {
                sounds.write(Sound::Tick);
                for entity in &old {
                    commands.entity(entity).despawn();
                }
                for (index, clay) in round.targets.iter().enumerate() {
                    spawn_trap(&mut commands, &clay_kit, index, clay.start);
                }
            }
            Event::Thrown(index) => {
                sounds.write(Sound::Throw);
                spawn_disc(&mut commands, &clay_kit, index);
            }
            Event::Broke(index) => {
                sounds.write(Sound::Break);
                for (entity, disc) in &discs {
                    if disc.0 == index {
                        commands.entity(entity).despawn();
                    }
                }
                burst(&mut commands, &clay_kit, &round, index);
            }
            Event::Finished => {
                sounds.write(Sound::Finish);
                next.set(Screen::Results);
            }
        }
    }

    // Only the last shell of a frame has its drawing on screen.
    let mut last = None;
    for shot in shots.read() {
        if shot.shooter == Shooter::Mouse && !hub.mouse_plays(&settings) {
            continue;
        }
        let color = hub.color(shot.shooter);
        let dir = glass_point(shot.aim, aspect) * eye.unit - from;
        let Some(fired) = round.shoot(shot.shooter, from, dir, shot.ago) else {
            sounds.write(Sound::Tick);
            let spent = round.phase == Phase::Flying && round.roster.left(shot.shooter) == 0;
            let why = if spent {
                "No shells left"
            } else {
                "Wait for the clay"
            };
            commands.spawn(Popup::note(shot.aim, why.into(), color));
            continue;
        };
        sounds.write(Sound::Shot);
        let flight = scene::Flight {
            from: shot.from.map(|from| from * eye.unit),
            eye: from,
            color,
            range: Some((eye.unit, LAYER)),
        };
        let tracers: Vec<_> = fired.paths.iter().filter_map(|p| beyond_glass(p)).collect();
        scene::spawn_tracers(&mut commands, &kit, &mut materials, flight, &tracers);
        let verdict = fired.lead.as_ref().map(super::clays::Lead::verdict);
        let verdict = verdict.unwrap_or_else(|| "Missed".into());
        commands.spawn(Popup::note(shot.aim, verdict, color));
        last = fired.lead.or(last);
    }
    if let Some(lead) = last {
        for panel in &panels {
            commands.entity(panel).despawn();
        }
        let (name, color) = (hub.name(lead.by), hub.color(lead.by));
        diagram::show_lead(&mut commands, &mut images, &fonts, &lead, name, color);
    }
}

fn spawn_trap(commands: &mut Commands, kit: &ClayKit, index: usize, start: Vec3) {
    let foot = start.with_y(FLOOR);
    for (skin, center, size) in [
        (&kit.metal, Vec3::Y * 0.16, Vec3::new(0.7, 0.32, 0.5)),
        (&kit.dark, Vec3::Y * 0.37, Vec3::new(0.12, 0.12, 0.12)),
    ] {
        commands.spawn((
            Trap,
            DespawnOnExit(Screen::Shotgun),
            Mesh3d(kit.block.clone()),
            MeshMaterial3d(skin.clone()),
            // Behind the clay, which starts in front of it.
            Transform::from_translation(foot + center - Vec3::Z * 0.4).with_scale(size),
            RenderLayers::layer(LAYER),
        ));
    }
    commands.spawn((
        CallRing(index),
        DespawnOnExit(Screen::Shotgun),
        Node {
            position_type: PositionType::Absolute,
            border: vh(0.4).all(),
            border_radius: BorderRadius::MAX,
            ..default()
        },
        BorderColor::from(theme::WARNING_INK),
    ));
}

fn spawn_disc(commands: &mut Commands, kit: &ClayKit, index: usize) {
    commands.spawn((
        Trail(index),
        DespawnOnExit(Screen::Shotgun),
        Mesh3d(kit.block.clone()),
        MeshMaterial3d(kit.trail.clone()),
        Transform::from_scale(Vec3::ZERO),
        NotShadowCaster,
        RenderLayers::layer(LAYER),
    ));
    commands
        .spawn((
            Disc(index),
            DespawnOnExit(Screen::Shotgun),
            Transform::default(),
            Visibility::default(),
        ))
        .with_children(|disc| {
            for (mesh, skin, y) in [
                (&kit.base, &kit.dark, -THICK / 2.0),
                (&kit.dome, &kit.bright, THICK / 2.0),
            ] {
                disc.spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(skin.clone()),
                    Transform::from_xyz(0.0, y, 0.0),
                    RenderLayers::layer(LAYER),
                ));
            }
        });
}

fn burst(commands: &mut Commands, kit: &ClayKit, round: &Clays, index: usize) {
    let clay = &round.targets[index];
    let at = clay.last_place(round.clock);
    let velocity = clay.velocity(round.clock);
    for piece in 0..PIECES {
        // The golden angle spreads the pieces evenly without a random number.
        let turn = f32::from(piece) * 2.4;
        let up = f32::from(piece) / f32::from(PIECES) * 2.0 - 1.0;
        let flat = (1.0 - up * up).sqrt();
        let out = Vec3::new(turn.cos() * flat, up, turn.sin() * flat);
        let skin = if piece % 2 == 0 {
            &kit.dark
        } else {
            &kit.bright
        };
        commands.spawn((
            Piece {
                velocity: velocity * 0.6 + out * (1.4 + 0.25 * f32::from(piece % 5)),
                turn: out * 14.0,
                age: 0.0,
            },
            DespawnOnExit(Screen::Shotgun),
            Mesh3d(kit.block.clone()),
            MeshMaterial3d(skin.clone()),
            Transform::from_translation(at + out * DISC * 0.6).with_scale(Vec3::new(
                0.045,
                0.012,
                0.03 + 0.005 * f32::from(piece % 4),
            )),
            RenderLayers::layer(LAYER),
        ));
    }
}

fn move_clays(
    mut commands: Commands,
    round: Res<Clays>,
    mut discs: Query<(Entity, &Disc, &mut Transform)>,
) {
    for (entity, disc, mut transform) in &mut discs {
        let Some(clay) = round.targets.get(disc.0) else {
            continue;
        };
        let Some(at) = clay.at(round.clock) else {
            // A broken clay stays until its event, which leaves the pieces in its place.
            if clay.landed(round.clock) {
                commands.entity(entity).despawn();
            }
            continue;
        };
        let spin = (round.clock * SPIN).fract() * std::f32::consts::TAU;
        transform.translation = at;
        transform.rotation =
            Quat::from_rotation_arc(Vec3::Y, clay.axis()) * Quat::from_rotation_y(spin);
    }
}

fn draw_trails(
    mut commands: Commands,
    round: Res<Clays>,
    mut trails: Query<(Entity, &Trail, &mut Transform)>,
) {
    for (entity, trail, mut transform) in &mut trails {
        let clay = round.targets.get(trail.0);
        let Some((clay, at)) = clay.and_then(|clay| Some((clay, clay.at(round.clock)?))) else {
            commands.entity(entity).despawn();
            continue;
        };
        let velocity = clay.velocity(round.clock);
        let length = velocity.length() * TRAIL.min(round.clock - clay.thrown);
        let back = velocity.normalize_or_zero();
        transform.translation = at - back * (DISC + length / 2.0);
        transform.rotation = Quat::from_rotation_arc(Vec3::Z, back);
        transform.scale = Vec3::new(0.03, 0.03, length);
    }
}

fn close_rings(
    mut commands: Commands,
    round: Res<Clays>,
    eye: Res<Eye>,
    window: Single<&Window>,
    settings: Res<Settings>,
    mut rings: Query<(Entity, &CallRing, &mut Node)>,
) {
    for (entity, ring, mut node) in &mut rings {
        let Some(clay) = round.targets.get(ring.0) else {
            continue;
        };
        let left = clay.thrown - round.clock;
        if left <= 0.0 {
            commands.entity(entity).despawn();
            continue;
        }
        let part = if settings.reduced_motion {
            0.5
        } else {
            left / CALL
        };
        let size = 6.0 + 14.0 * part;
        (node.width, node.height) = (vh(size), vh(size));
        (node.left, node.top) = on_screen(&eye, &window, clay.start);
        node.margin = UiRect::new(vh(-size / 2.0), Val::ZERO, vh(-size / 2.0), Val::ZERO);
    }
}

fn scatter_pieces(
    mut commands: Commands,
    time: Res<Time>,
    mut pieces: Query<(Entity, &mut Piece, &mut Transform)>,
) {
    let seconds = time.delta_secs();
    for (entity, mut piece, mut transform) in &mut pieces {
        piece.age += seconds;
        if piece.age > FADE || transform.translation.y < FLOOR {
            commands.entity(entity).despawn();
            continue;
        }
        piece.velocity.y -= 9.8 * seconds;
        transform.translation += piece.velocity * seconds;
        transform.rotate(Quat::from_scaled_axis(piece.turn * seconds));
    }
}
