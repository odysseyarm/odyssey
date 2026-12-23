//! The dungeon. It has one room so far, where the jailer waits in the dark.

mod hurtbox;
mod rules;
mod sounds;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bevy::animation::{AnimatedBy, AnimationTargetId};
use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::audio::Volume;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::SystemParam;
use bevy::gltf::{Gltf, GltfExtras};
use bevy::image::ImageAddressMode;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::picking::mesh_picking::ray_cast::MeshRayCast;
use bevy::prelude::*;
use bevy::world_serialization::WorldInstanceReady;
use hurtbox::Hurtbox;
use rules::{Event, Part};
pub(crate) use rules::{Fight, HEARTS};
use sounds::{Bank, EARS};

use crate::flashlight::{self, Flashlights};
use crate::game::Screen;
use crate::mips;
use crate::players::{Hub, Mouse, Shooter, Shot, playing_aims};
use crate::range::look_at;
use crate::scene::{self, Kit};
use crate::settings::Settings;
use crate::sound::Sound;
use crate::trace::Frame;
use crate::ui::Popup;
use crate::window::{Eye, screen_point};

const LAYER: usize = 2;
/// Meters below the center of the screen.
const FLOOR: f32 = -1.35;
/// About a third of the brightness of the indoor range at night.
const NIGHT: f32 = 8.0;
const LANTERN: f32 = 20_000.0;
const JAILER: &str = "embedded://dungeon/jailer.glb";
const ROOM: &str = "embedded://dungeon/dungeon.glb";
/// Seconds in which one clip replaces another.
const BLEND: Duration = Duration::from_millis(150);

/// Pieces of the kit, with their place on the floor and their turn in quarters.
const FURNITURE: [(&str, Vec3, f32); 20] = [
    ("wall", Vec3::new(-6.0, 0.0, 2.0), 1.0),
    ("wall", Vec3::new(-6.0, 0.0, -2.0), 1.0),
    ("niche", Vec3::new(-6.0, 0.0, -6.0), 1.0),
    ("wall", Vec3::new(-6.0, 0.0, -10.0), 1.0),
    ("wall", Vec3::new(6.0, 0.0, 2.0), -1.0),
    ("wall", Vec3::new(6.0, 0.0, -2.0), -1.0),
    ("niche", Vec3::new(6.0, 0.0, -6.0), -1.0),
    ("wall", Vec3::new(6.0, 0.0, -10.0), -1.0),
    ("wall", Vec3::new(-4.0, 0.0, -12.0), 0.0),
    ("doorway", Vec3::new(0.0, 0.0, -12.0), 0.0),
    ("door", Vec3::new(0.0, 0.0, -12.0), 0.0),
    ("wall", Vec3::new(4.0, 0.0, -12.0), 0.0),
    ("banner", Vec3::new(-3.4, 2.8, -12.0), 0.0),
    ("banner", Vec3::new(3.4, 2.8, -12.0), 0.0),
    ("column", Vec3::new(-2.9, 0.0, -5.0), 0.0),
    ("column", Vec3::new(2.9, 0.0, -5.0), 0.0),
    ("column", Vec3::new(-2.9, 0.0, -9.0), 0.0),
    ("column", Vec3::new(2.9, 0.0, -9.0), 0.0),
    ("sarcophagus", Vec3::new(-4.6, 0.0, -8.0), 0.2),
    ("bones", Vec3::new(1.9, 0.0, -4.4), 0.3),
];

#[derive(Resource)]
struct Models {
    jailer: Handle<Gltf>,
    room: Handle<Gltf>,
}

/// A mesh that stops shots. Shots at the jailer meet its hurtboxes instead.
#[derive(Component)]
struct Wall;

#[derive(Component, Default)]
struct Jailer {
    clips: HashMap<String, AnimationNodeIndex>,
    joints: HashMap<String, Entity>,
    player: Option<Entity>,
    /// The turn of the fight whose clip plays.
    turn: Option<u32>,
    /// The time in the clip up to which its sounds have been played.
    heard: f32,
}

/// A broken part that falls to the floor.
#[derive(Component)]
struct Loose {
    velocity: Vec3,
    spin: Vec3,
    radius: f32,
}

/// Something that the rules decided, and where on the screen and in the room.
#[derive(Message)]
struct Happened {
    event: Event,
    shot: Option<(Vec2, Vec3)>,
}

/// Follows the key while an attack can be stopped.
#[derive(Component)]
pub(crate) struct KeyMark;

/// Closes around the key until the attack arrives.
#[derive(Component)]
pub(crate) struct KeyRing;

/// The strength of the jailer, as the width of a bar.
#[derive(Component)]
pub(crate) struct Strength;

/// The edge of the screen, which lights up when the group loses a heart.
#[derive(Component)]
pub(crate) struct Wound;

pub(crate) struct DungeonPlugin;

impl Plugin for DungeonPlugin {
    fn build(&self, app: &mut App) {
        let files = app.world().resource::<EmbeddedAssetRegistry>();
        let embed = |url: &str, bytes: &'static [u8]| {
            let path = url.trim_start_matches("embedded://");
            files.insert_asset(PathBuf::new(), Path::new(path), bytes);
        };
        embed(JAILER, include_bytes!("../../assets/jailer.glb"));
        embed(ROOM, include_bytes!("../../assets/dungeon.glb"));
        app.add_message::<Happened>()
            .add_systems(OnEnter(Screen::Dungeon), enter)
            .add_systems(OnExit(Screen::Dungeon), leave)
            .add_systems(
                Update,
                (build, play, react, act, speak, fall, shine)
                    .chain()
                    .run_if(in_state(Screen::Dungeon)),
            )
            .add_systems(
                PostUpdate,
                show.after(TransformSystems::Propagate)
                    .run_if(in_state(Screen::Dungeon)),
            );
    }
}

fn enter(
    mut commands: Commands,
    camera: Single<(Entity, &mut Camera), With<Camera3d>>,
    assets: Res<AssetServer>,
    models: Option<Res<Models>>,
    bank: Option<Res<Bank>>,
    settings: Res<Settings>,
    mut sources: ResMut<Assets<AudioSource>>,
    mut frame: ResMut<Frame>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    // The ray tracer knows only the lagoon.
    frame.wipe = 0.0;
    let (camera, mut view) = camera.into_inner();
    view.clear_color = ClearColorConfig::Custom(Color::BLACK);
    scene::enter_room(&mut commands.entity(camera), LAYER);
    commands.entity(camera).insert(SpatialListener::new(EARS));
    *ambient = GlobalAmbientLight {
        brightness: NIGHT,
        color: Color::srgb(0.86, 0.92, 1.0),
        ..default()
    };
    if models.is_none() {
        commands.insert_resource(Models {
            jailer: assets.load(JAILER),
            room: assets.load(ROOM),
        });
    }
    let mut air = |bank: &Bank| {
        commands.spawn((
            DespawnOnExit(Screen::Dungeon),
            AudioPlayer::new(bank.air("dungeon")),
            PlaybackSettings::LOOP.with_volume(Volume::Linear(settings.volume as f32 / 100.0)),
        ));
    };
    if let Some(bank) = bank {
        air(&bank);
    } else {
        let bank = Bank::new(&mut sources);
        air(&bank);
        commands.insert_resource(bank);
    }
}

fn leave(
    mut commands: Commands,
    camera: Single<(Entity, &mut Camera), With<Camera3d>>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    let (camera, mut view) = camera.into_inner();
    view.clear_color = ClearColorConfig::Default;
    scene::leave_room(&mut commands.entity(camera));
    commands.entity(camera).remove::<SpatialListener>();
    *ambient = scene::ambient();
}

fn build(
    mut commands: Commands,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    assets: Res<AssetServer>,
    fight: Res<Fight>,
    built: Query<(), With<Jailer>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut sharpened: Local<bool>,
) {
    let loaded = |model| assets.is_loaded_with_dependencies(model);
    if !built.is_empty() || !loaded(&models.jailer) || !loaded(&models.room) {
        return;
    }
    let (Some(jailer), Some(room)) = (gltfs.get(&models.jailer), gltfs.get(&models.room)) else {
        return;
    };
    if !*sharpened {
        *sharpened = true;
        sharpen(&assets, &mut images, &mut materials);
    }
    let mut piece = |name: &str, at: Vec3, quarters: f32| {
        let turn = Quat::from_rotation_y(quarters * std::f32::consts::FRAC_PI_2);
        let at = Transform::from_translation(at + Vec3::Y * FLOOR).with_rotation(turn);
        commands
            .spawn((
                DespawnOnExit(Screen::Dungeon),
                WorldAssetRoot(room.named_scenes[name].clone()),
                at,
            ))
            .observe(furnish);
    };
    for x in [-4.0, 0.0, 4.0] {
        for z in [2.0, -2.0, -6.0, -10.0] {
            piece("floor", Vec3::new(x, 0.0, z), 0.0);
            piece("ceiling", Vec3::new(x, 3.2, z), 0.0);
        }
    }
    for (name, at, quarters) in FURNITURE {
        piece(name, at, quarters);
    }
    commands
        .spawn((
            DespawnOnExit(Screen::Dungeon),
            Jailer::default(),
            WorldAssetRoot(jailer.scenes[0].clone()),
            Transform::from_xyz(0.0, FLOOR, -fight.away),
        ))
        .observe(furnish)
        .observe(assemble);
}

/// Adds the smaller copies that glTF textures lack.
fn sharpen(
    assets: &AssetServer,
    images: &mut Assets<Image>,
    materials: &mut Assets<StandardMaterial>,
) {
    let ids: Vec<_> = images
        .ids()
        .filter(|id| {
            let path = assets.get_path(*id);
            path.is_some_and(|path| path.path().starts_with("dungeon"))
        })
        .collect();
    for id in ids {
        if let Some(mut image) = images.get_mut(id) {
            let small = std::mem::take(&mut *image);
            *image = mips::with_mips(small);
            image.sampler = mips::sampler(ImageAddressMode::Repeat);
        }
    }
    // A material keeps the texture it was prepared with until the material itself changes. Going
    // through the materials marks them all as changed.
    for _ in materials.iter_mut() {}
}

/// A model arrives on the layer of the lagoon.
fn furnish(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    children: Query<&Children>,
    solid: Query<(), (With<Mesh3d>, Without<SkinnedMesh>)>,
) {
    for part in children.iter_descendants(ready.entity) {
        let mut part_commands = commands.entity(part);
        part_commands.insert(RenderLayers::layer(LAYER));
        if solid.contains(part) {
            part_commands.insert(Wall);
        }
    }
}

fn assemble(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    children: Query<&Children>,
    parts: Query<(Option<&Name>, Option<&GltfExtras>, Has<AnimationPlayer>)>,
    mut jailers: Query<&mut Jailer>,
) {
    let (Ok(mut jailer), Some(gltf)) = (jailers.get_mut(ready.entity), gltfs.get(&models.jailer))
    else {
        return;
    };
    let (names, clips): (Vec<_>, Vec<_>) = gltf
        .named_animations
        .iter()
        .map(|(name, clip)| (name.to_string(), clip.clone()))
        .unzip();
    let (graph, nodes) = AnimationGraph::from_clips(clips);
    jailer.clips = names.into_iter().zip(nodes).collect();
    let graph = graphs.add(graph);
    for part in children.iter_descendants(ready.entity) {
        let Ok((name, extras, plays)) = parts.get(part) else {
            continue;
        };
        if let Some(name) = name {
            jailer.joints.insert(name.to_string(), part);
        }
        if plays {
            jailer.player = Some(part);
            commands.entity(part).insert((
                AnimationGraphHandle(graph.clone()),
                AnimationTransitions::new(),
            ));
        }
        let Some(hurtbox) = extras.and_then(|extras| Hurtbox::read(&extras.value)) else {
            continue;
        };
        if Part::named(&hurtbox.part) == Part::Lantern {
            commands.entity(part).with_child((
                RenderLayers::layer(LAYER),
                PointLight {
                    color: Color::srgb(1.0, 0.55, 0.22),
                    intensity: LANTERN,
                    range: 6.0,
                    ..default()
                },
            ));
        }
        commands.entity(part).insert(hurtbox);
    }
}

/// What an aim meets: the jailer, or the room.
#[derive(SystemParam)]
struct Sight<'w, 's> {
    rays: MeshRayCast<'w, 's>,
    eye: Res<'w, Eye>,
    window: Single<'w, 's, &'static Window>,
    walls: Query<'w, 's, (), With<Wall>>,
    hurtboxes: Query<'w, 's, (&'static Hurtbox, &'static GlobalTransform)>,
}

impl Sight<'_, '_> {
    /// The points on the glass and at the end of the line, and the part of the jailer there.
    fn along(&mut self, aim: Vec2) -> (Vec3, Vec3, Option<Part>) {
        let aspect = self.window.width() / self.window.height().max(1.0);
        let walls = &self.walls;
        let solid = |entity: Entity| walls.contains(entity);
        let (glass, end, _) = look_at(&mut self.rays, &self.eye, aim, aspect, &solid);
        let from = self.eye.in_scene();
        let line = end - from;
        // In lengths of `line`, so the wall is at 1.
        let hit = self
            .hurtboxes
            .iter()
            .filter_map(|(hurtbox, at)| {
                let far = hurtbox.enters(&at.affine(), from, line)?;
                (far < 1.0).then(|| (far, Part::named(&hurtbox.part)))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match hit {
            Some((far, part)) => (glass, from + line * far, Some(part)),
            None => (glass, end, None),
        }
    }
}

fn play(
    mut commands: Commands,
    time: Res<Time>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    kit: Res<Kit>,
    built: Query<&Jailer>,
    mut fight: ResMut<Fight>,
    mut sight: Sight,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut happened: MessageWriter<Happened>,
) {
    if built.iter().all(|jailer| jailer.player.is_none()) {
        shots.clear();
        return;
    }
    let players = hub.present(&settings).len();
    for event in fight.advance(time.delta_secs(), players) {
        happened.write(Happened { event, shot: None });
    }
    for shot in shots.read() {
        if shot.shooter == Shooter::Mouse && !hub.mouse_plays(&settings) {
            continue;
        }
        let (glass, end, part) = sight.along(shot.aim);
        scene::spawn_tracer(
            &mut commands,
            &kit,
            &mut materials,
            scene::Flight {
                from: shot.from,
                eye: sight.eye.in_scene(),
                color: hub.color(shot.shooter),
                range: Some((sight.eye.unit, LAYER)),
            },
            &scene::straight(glass, end),
        );
        sounds.write(Sound::Shot);
        for event in fight.shoot(shot.shooter, part) {
            let shot = Some((shot.aim, end));
            happened.write(Happened { event, shot });
        }
    }
}

fn react(
    mut commands: Commands,
    mut happened: MessageReader<Happened>,
    bank: Res<Bank>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    jailer: Single<(&Jailer, &GlobalTransform)>,
    places: Query<&GlobalTransform>,
    children: Query<&Children>,
    hurtboxes: Query<(), With<Hurtbox>>,
    mut sounds: MessageWriter<Sound>,
    mut next: ResMut<NextState<Screen>>,
) {
    let (jailer, place) = *jailer;
    let volume = settings.volume as f32 / 100.0;
    for Happened { event, shot } in happened.read() {
        let (aim, at) = shot.unwrap_or((Vec2::splat(0.5), place.translation() + Vec3::Y * 1.5));
        let sound = match event {
            Event::Hit { part, .. } | Event::Clang(part) => match part {
                Part::Body | Part::Head => Some("flesh_hit"),
                _ => Some("shield_hit"),
            },
            Event::Missed => Some("stone_hit"),
            Event::LockBroke(_) => Some("lock_break"),
            Event::LanternOut => Some("lantern_out"),
            Event::Hurt => Some("flesh_hit"),
            _ => None,
        };
        if let Some(sound) = sound {
            commands.spawn(sounds::placed(bank.get(sound), at, 1.0, volume));
        }
        // The joint leaves the skeleton. A clip would pull it back, because every clip holds every
        // joint.
        let mut release = |name: &str| {
            let joint = *jailer.joints.get(name)?;
            for part in children.iter_descendants(joint) {
                if hurtboxes.contains(part) {
                    commands.entity(part).despawn();
                }
            }
            commands
                .entity(joint)
                .remove::<(AnimationTargetId, AnimatedBy)>();
            Some((joint, places.get(joint).ok()?.compute_transform()))
        };
        let mut dropped = None;
        match event {
            Event::LockBroke(index) => {
                let loose = Loose {
                    velocity: Vec3::new(*index as f32 * 0.8 - 0.8, 1.2, 1.6),
                    spin: Vec3::new(5.0, 2.0, 3.0),
                    radius: 0.05,
                };
                dropped = release(&format!("lock_{index}")).zip(Some(loose));
            }
            Event::CageOpened => {
                let loose = Loose {
                    velocity: Vec3::new(0.9, 1.8, 1.4),
                    spin: Vec3::new(3.0, 0.5, -2.5),
                    radius: 0.22,
                };
                dropped = release("cage").zip(Some(loose));
            }
            Event::LanternOut => {
                let glow = release("glow");
                let lamp = jailer.joints.get("lantern");
                let lights = lamp.into_iter().flat_map(|lamp| {
                    let parts = children.iter_descendants(*lamp);
                    parts.filter(|part| hurtboxes.contains(*part))
                });
                for hurtbox in lights {
                    commands.entity(hurtbox).despawn_children();
                }
                if let Some((glow, _)) = glow {
                    commands
                        .entity(glow)
                        .insert(Transform::from_scale(Vec3::splat(0.001)));
                }
            }
            Event::Beaten => {
                sounds.write(Sound::Finish);
            }
            Event::Finished => next.set(Screen::Results),
            _ => {}
        }
        if let Some(((joint, at), loose)) = dropped {
            commands.entity(joint).remove::<ChildOf>().insert((
                DespawnOnExit(Screen::Dungeon),
                at,
                loose,
            ));
        }
        let note = match event {
            Event::Hit { points, .. } => format!("+{points}"),
            Event::Clang(Part::Cage | Part::Head) => "Locked".into(),
            Event::Blocked { .. } => "Stopped!".into(),
            Event::LockBroke(_) => "Lock broken".into(),
            Event::LanternOut => "Lights out".into(),
            _ => continue,
        };
        // A second note about the same shot goes below the first.
        let below = f32::from(u8::from(!matches!(event, Event::Hit { .. }))) * 0.05;
        let color = match event {
            Event::Hit { by, .. } | Event::Blocked { by } => hub.color(*by),
            _ => Color::WHITE,
        };
        commands.spawn(Popup::note(aim + Vec2::Y * below, note, color));
    }
}

/// Moves the jailer, and plays the clip of its act.
fn act(
    fight: Res<Fight>,
    jailer: Single<(&mut Jailer, &mut Transform)>,
    mut players: Query<(&mut AnimationPlayer, &mut AnimationTransitions)>,
) {
    let (mut jailer, mut at) = jailer.into_inner();
    at.translation.z = -fight.away;
    if jailer.turn == Some(fight.turn) {
        return;
    }
    let Some((mut player, mut transitions)) = jailer
        .player
        .and_then(|player| players.get_mut(player).ok())
    else {
        return;
    };
    let clip = jailer.clips[fight.act.clip()];
    let blend = if jailer.turn.is_some() {
        BLEND
    } else {
        Duration::ZERO
    };
    let playing = transitions.play(&mut player, clip, blend);
    if fight.act.repeats() {
        playing.repeat();
    }
    playing.seek_to(fight.act.skipped());
    jailer.turn = Some(fight.turn);
    jailer.heard = fight.act.skipped();
}

fn speak(
    mut commands: Commands,
    bank: Res<Bank>,
    fight: Res<Fight>,
    settings: Res<Settings>,
    time: Res<Time>,
    jailer: Single<(&mut Jailer, &GlobalTransform)>,
    players: Query<&AnimationPlayer>,
) {
    let (mut jailer, at) = jailer.into_inner();
    let clip = fight.act.clip();
    let playing = jailer.player.and_then(|player| {
        players
            .get(player)
            .ok()?
            .animation(*jailer.clips.get(clip)?)
    });
    let Some(playing) = playing else { return };
    let (from, now) = (jailer.heard, playing.seek_time());
    jailer.heard = now;
    let at = at.translation() + Vec3::Y * 1.5;
    for sound in sounds::cues("jailer", clip, from, now) {
        let volume = settings.volume as f32 / 100.0;
        commands.spawn(sounds::placed(
            bank.get(sound),
            at,
            time.elapsed_secs(),
            volume,
        ));
    }
}

fn fall(time: Res<Time>, mut parts: Query<(&mut Loose, &mut Transform)>) {
    let seconds = time.delta_secs();
    for (mut loose, mut at) in &mut parts {
        loose.velocity.y -= 9.8 * seconds;
        at.translation += loose.velocity * seconds;
        at.rotate(Quat::from_scaled_axis(loose.spin * seconds));
        let rest = FLOOR + loose.radius;
        if at.translation.y < rest {
            at.translation.y = rest;
            loose.velocity *= Vec3::new(0.6, -0.35, 0.6);
            loose.spin *= 0.5;
        }
    }
}

fn shine(
    mut commands: Commands,
    hub: Res<Hub>,
    mouse: Res<Mouse>,
    settings: Res<Settings>,
    mut sight: Sight,
    mut lights: Flashlights,
) {
    let ends = playing_aims(&hub, &mouse, &settings)
        .into_iter()
        .map(|(shooter, aim)| (shooter, sight.along(aim).1))
        .collect();
    let eye = sight.eye.in_scene();
    flashlight::shine(
        &mut commands,
        &mut lights,
        eye,
        ends,
        LAYER,
        Screen::Dungeon,
    );
}

/// Shows the state of the fight in the nodes that `ui` made.
fn show(
    fight: Res<Fight>,
    eye: Res<Eye>,
    window: Single<&Window>,
    hurtboxes: Query<(&Hurtbox, &GlobalTransform)>,
    marks: Query<(&mut Node, &mut Visibility), With<KeyMark>>,
    rings: Query<&mut Node, (With<KeyRing>, Without<KeyMark>)>,
    bars: Query<&mut Node, (With<Strength>, Without<KeyMark>, Without<KeyRing>)>,
    edges: Query<&mut BorderColor, With<Wound>>,
) {
    let warning = fight.warning();
    let key = hurtboxes
        .iter()
        .filter(|(hurtbox, _)| Part::named(&hurtbox.part) == Part::Key);
    let (sum, count) = key.fold((Vec3::ZERO, 0.0), |(sum, count), (_, at)| {
        (sum + at.translation(), count + 1.0)
    });
    let from = eye.in_scene();
    let line = sum / f32::max(count, 1.0) - from;
    let glass = from + line * (from.z / -line.z);
    let at = screen_point(glass, window.width() / window.height().max(1.0));
    for (mut node, mut visibility) in marks {
        (node.left, node.top) = (percent(at.x * 100.0), percent(at.y * 100.0));
        visibility.set_if_neq(if warning.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    for mut node in rings {
        let size = 14.0 + 22.0 * warning.unwrap_or_default();
        (node.width, node.height) = (vh(size), vh(size));
        (node.left, node.top) = (vh(-size / 2.0), vh(-size / 2.0));
    }
    for mut node in bars {
        node.width = percent(fight.strength() * 100.0);
    }
    for mut edge in edges {
        *edge = BorderColor::from(crate::theme::DANGER_INK.with_alpha(fight.wound()));
    }
}
