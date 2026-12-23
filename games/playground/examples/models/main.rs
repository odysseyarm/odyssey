//! Shows the models of the sewer and the dungeon under a gun light, through the `ParaLXR` window.
//!
//! `cargo run --example models -- <sewer|dungeon|boss|creatures|props> [picture.png x y lean light]`
//! `cargo run --release --example models -- crowd [creatures] [lights]`
//! `cargo run --example models -- sounds [folder]`
//!
//! The mouse aims, A and D lean, L turns on the room light, Space plays the next clip with its
//! sounds, and a click logs the part that a shot hits. With a picture, it saves one frame and quits. `x` and `y` are
//! the aim as a fraction of the screen, `lean` is in meters, and `light` is 1 for the room light.
//!
//! `crowd` fills the dungeon with creatures, sweeps the gun lights over them, logs how long frames
//! take without vertical sync, and quits. `sounds` writes every sound to a WAV file.

use std::f32::consts::{FRAC_PI_2, PI};

use bevy::anti_alias::smaa::Smaa;
use bevy::audio::{SpatialScale, Volume};
use bevy::camera::Hdr;
use bevy::diagnostic::DiagnosticsStore;
use bevy::gltf::{Gltf, GltfExtras};
use bevy::image::ImageAddressMode;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::pbr::ScreenSpaceAmbientOcclusion;
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings};
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use bevy::window::PresentMode;
use bevy::world_serialization::WorldInstanceReady;

mod hurtbox;
#[path = "../../src/mips.rs"]
mod mips;
mod sounds;
#[expect(dead_code, reason = "the viewer needs only the projection")]
#[path = "../../src/window.rs"]
mod window;

mod rules {
    pub(crate) const DESIGN_EYE: bevy::math::Vec3 = bevy::math::Vec3::new(0.0, 0.08, 2.0);
}

use hurtbox::Hurtbox;
use rules::DESIGN_EYE;
use sounds::{CUES, SOUNDS};
use window::{WindowProjection, glass_point};

/// These match the night range, so that the models look here as they do in the game.
const FLOOR: f32 = -1.35;
const LIGHT_AT: Vec3 = Vec3::new(0.1, -0.15, -0.2);
const LUMENS: f32 = 480_000.0;
const LANTERN: f32 = 20_000.0;
const NIGHT: f32 = 8.0;
const DAY: f32 = 700.0;

/// Bevy's output makes a sound louder in the wrong ear when its distance, times this scale, is less
/// than 1. With this scale, everything behind the glass stays beyond that. The ears are far apart,
/// because closer ones hardly tell the sides apart.
const HEARING: f32 = 0.3;
const EARS: f32 = 12.0;

const CREATURES: [&str; 8] = [
    "rat", "roach", "worm", "spider", "bat", "slime", "skeleton", "chest",
];

#[derive(Resource)]
struct Bank(Vec<(&'static str, Handle<AudioSource>)>);

#[derive(Resource)]
struct Files(Vec<(&'static str, Handle<Gltf>)>);

struct Picture {
    path: String,
    aim: Vec2,
    lean: f32,
    light: bool,
}

#[derive(Resource)]
struct Options {
    scene: String,
    picture: Option<Picture>,
    crowd: Option<Crowd>,
}

#[derive(Clone, Copy)]
struct Crowd {
    creatures: usize,
    lights: usize,
}

#[derive(Component)]
struct Beam(usize);

#[derive(Component)]
struct Clips {
    creature: &'static str,
    player: Entity,
    nodes: Vec<(String, AnimationNodeIndex)>,
    at: usize,
    /// The time in the clip up to which its sounds have been played.
    heard: f32,
}

#[derive(Component)]
struct Plays {
    creature: &'static str,
    file: Handle<Gltf>,
    clip: &'static str,
}

fn main() -> AppExit {
    let mut arguments = std::env::args().skip(1);
    let scene = arguments.next().unwrap_or_else(|| "sewer".into());
    if scene == "sounds" {
        return write_sounds(&arguments.next().unwrap_or_else(|| "target/sounds".into()));
    }
    let crowd = (scene == "crowd").then(|| {
        let mut count = |default| {
            arguments.next().map_or(default, |text| {
                text.parse().expect("the counts are whole numbers")
            })
        };
        Crowd {
            creatures: count(24),
            lights: count(4),
        }
    });
    let picture = arguments.next().map(|path| {
        let mut number = |default: f32| {
            arguments
                .next()
                .and_then(|text| text.parse().ok())
                .unwrap_or(default)
        };
        Picture {
            path,
            aim: Vec2::new(number(0.5), number(0.5)),
            lean: number(0.0),
            light: number(0.0) > 0.0,
        }
    });
    let lit = picture.as_ref().is_some_and(|picture| picture.light);
    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "Odyssey models".into(),
            resolution: (1600, 900).into(),
            present_mode: if crowd.is_some() {
                PresentMode::AutoNoVsync
            } else {
                PresentMode::AutoVsync
            },
            ..default()
        }),
        ..default()
    }));
    if crowd.is_some() {
        app.add_plugins(RenderDiagnosticsPlugin)
            .add_systems(Update, clock);
    } else if picture.is_none() {
        app.add_systems(Startup, fill_bank)
            .add_systems(Update, speak.after(clips));
    }
    app.insert_resource(ClearColor(Color::BLACK))
        .insert_resource(GlobalAmbientLight {
            brightness: if lit { DAY } else { NIGHT },
            color: Color::srgb(0.86, 0.92, 1.0),
            ..default()
        })
        .insert_resource(Options {
            scene,
            picture,
            crowd,
        })
        .add_observer(arm)
        .add_systems(Startup, setup)
        .add_systems(Update, (build, view, clips, save))
        .run()
}

fn write_sounds(folder: &str) -> AppExit {
    let written = std::fs::create_dir_all(folder).and_then(|()| {
        SOUNDS.iter().try_for_each(|sound| {
            let file = sounds::encode((sound.make)().into_iter());
            std::fs::write(format!("{folder}/{}.wav", sound.name), &file.bytes)
        })
    });
    match written {
        Ok(()) => {
            println!("{} sounds are in {folder}", SOUNDS.len());
            AppExit::Success
        }
        Err(error) => {
            eprintln!("cannot write to {folder}: {error}");
            AppExit::error()
        }
    }
}

fn fill_bank(
    mut commands: Commands,
    mut sources: ResMut<Assets<AudioSource>>,
    options: Res<Options>,
) {
    let place = if options.scene == "sewer" {
        "sewer"
    } else {
        "dungeon"
    };
    let bank = SOUNDS.iter().map(|sound| {
        let source = sources.add(sounds::encode((sound.make)().into_iter()));
        if sound.repeats && sound.name.starts_with(place) {
            commands.spawn((AudioPlayer::new(source.clone()), PlaybackSettings::LOOP));
        }
        (sound.name, source)
    });
    let bank = bank.collect();
    commands.insert_resource(Bank(bank));
}

/// Plays the sounds of every clip when it reaches them.
fn speak(
    mut commands: Commands,
    bank: Res<Bank>,
    time: Res<Time>,
    mut models: Query<(&mut Clips, &GlobalTransform)>,
    players: Query<&AnimationPlayer>,
) {
    for (mut clips, at) in &mut models {
        let (clip, node) = clips.nodes[clips.at].clone();
        let Some(active) = players
            .get(clips.player)
            .ok()
            .and_then(|player| player.animation(node))
        else {
            continue;
        };
        let (from, now) = (clips.heard, active.seek_time());
        clips.heard = now;
        for (creature, name, moment, sound) in CUES {
            // `now` is smaller than `from` after the clip has started again.
            let passed = if from <= now {
                (from..now).contains(&moment)
            } else {
                moment >= from || moment < now
            };
            if creature != clips.creature || name != clip || !passed {
                continue;
            }
            let source = bank.0.iter().find(|(name, _)| *name == sound);
            let (_, source) = source.expect("a test checks the names in the cues");
            // A small change of speed keeps a sound that repeats from sounding like a machine.
            let speed = 0.94 + 0.12 * (time.elapsed_secs() * 7.3).fract();
            commands.spawn((
                AudioPlayer::new(source.clone()),
                PlaybackSettings::DESPAWN
                    .with_spatial(true)
                    .with_spatial_scale(SpatialScale::new(HEARING))
                    .with_volume(Volume::Linear(4.0))
                    .with_speed(speed),
                Transform::from_translation(at.translation()),
            ));
        }
    }
}

fn setup(mut commands: Commands, assets: Res<AssetServer>, options: Res<Options>) {
    let names = ["sewer", "dungeon", "jailer"].into_iter().chain(CREATURES);
    let files = names.map(|name| (name, assets.load(format!("{name}.glb"))));
    commands.insert_resource(Files(files.collect()));
    commands.spawn((
        Camera3d::default(),
        Hdr,
        Msaa::Off,
        Bloom::NATURAL,
        ScreenSpaceAmbientOcclusion::default(),
        Smaa::default(),
        Projection::custom(WindowProjection {
            eye: DESIGN_EYE,
            aspect: 16.0 / 9.0,
        }),
        Transform::from_translation(DESIGN_EYE),
        SpatialListener::new(EARS),
    ));
    for index in 0..options.crowd.map_or(1, |crowd| crowd.lights) {
        commands.spawn((
            Beam(index),
            SpotLight {
                color: Color::srgb(0.95, 0.97, 1.0),
                range: 90.0,
                inner_angle: 0.07,
                outer_angle: 0.21,
                shadow_maps_enabled: true,
                ..default()
            },
            Transform::default(),
        ));
    }
}

struct Stage<'a, 'w, 's> {
    commands: &'a mut Commands<'w, 's>,
    files: &'a Files,
    gltfs: &'a Assets<Gltf>,
}

impl Stage<'_, '_, '_> {
    fn file(&self, name: &str) -> &(&'static str, Handle<Gltf>) {
        let file = self.files.0.iter().find(|(file, _)| *file == name);
        file.expect("setup loads every file")
    }

    /// A piece of a kit, at a place on the floor, turned about the upright axis.
    fn piece(&mut self, kit: &str, name: &str, at: Vec3, turn: f32) {
        let gltf = self.gltfs.get(&self.file(kit).1).expect("files are loaded");
        let Some(scene) = gltf.named_scenes.get(name) else {
            panic!("{kit}.glb has no {name}");
        };
        let at = Transform::from_translation(at + Vec3::Y * FLOOR)
            .with_rotation(Quat::from_rotation_y(turn));
        self.commands.spawn((WorldAssetRoot(scene.clone()), at));
    }

    fn creature(&mut self, name: &str, clip: &'static str, at: Vec3, turn: f32) {
        let (creature, file) = self.file(name).clone();
        let gltf = self.gltfs.get(&file).expect("files are loaded");
        let at = Transform::from_translation(at + Vec3::Y * FLOOR)
            .with_rotation(Quat::from_rotation_y(turn));
        self.commands
            .spawn((
                WorldAssetRoot(gltf.scenes[0].clone()),
                at,
                Plays {
                    creature,
                    file,
                    clip,
                },
            ))
            .observe(play);
    }
}

fn arm(added: On<Add<GltfExtras>>, mut commands: Commands, extras: Query<&GltfExtras>) {
    if let Some(hurtbox) = extras
        .get(added.entity)
        .ok()
        .and_then(|e| Hurtbox::read(&e.value))
    {
        if hurtbox.part == "lantern" {
            commands.entity(added.entity).with_child(PointLight {
                color: Color::srgb(1.0, 0.55, 0.22),
                intensity: LANTERN,
                range: 6.0,
                ..default()
            });
        }
        commands.entity(added.entity).insert(hurtbox);
    }
}

fn play(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    plays: Query<&Plays>,
    children: Query<&Children>,
    gltfs: Res<Assets<Gltf>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut players: Query<&mut AnimationPlayer>,
) {
    let Ok(Plays {
        creature,
        file,
        clip: first,
    }) = plays.get(ready.entity)
    else {
        return;
    };
    let named = &gltfs
        .get(file)
        .expect("its scene is loaded")
        .named_animations;
    let mut clips: Vec<_> = named
        .iter()
        .map(|(name, clip)| (name.to_string(), clip))
        .collect();
    clips.sort_by(|a, b| a.0.cmp(&b.0));
    let (graph, nodes) = AnimationGraph::from_clips(clips.iter().map(|(_, clip)| (*clip).clone()));
    let graph = graphs.add(graph);
    let nodes: Vec<_> = clips.into_iter().map(|(name, _)| name).zip(nodes).collect();
    for child in children.iter_descendants(ready.entity) {
        let Ok(mut player) = players.get_mut(child) else {
            continue;
        };
        let at = nodes.iter().position(|(name, _)| name == first);
        if let Some(at) = at {
            player.play(nodes[at].1).repeat();
        }
        commands
            .entity(child)
            .insert(AnimationGraphHandle(graph.clone()));
        commands.entity(ready.entity).insert(Clips {
            creature,
            heard: 0.0,
            player: child,
            nodes: nodes.clone(),
            at: at.unwrap_or_default(),
        });
    }
}

fn build(
    mut commands: Commands,
    files: Res<Files>,
    gltfs: Res<Assets<Gltf>>,
    assets: Res<AssetServer>,
    options: Res<Options>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut built: Local<bool>,
) {
    if *built
        || !files
            .0
            .iter()
            .all(|(_, file)| assets.is_loaded_with_dependencies(file))
    {
        return;
    }
    *built = true;
    for (_, image) in images.iter_mut() {
        let texture = &image.texture_descriptor;
        let plain = matches!(
            texture.format,
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
        );
        if plain && texture.size.width > 1 && texture.mip_level_count == 1 {
            let small = std::mem::take(image);
            *image = mips::with_mips(small);
            image.sampler = mips::sampler(ImageAddressMode::Repeat);
        }
    }
    // A material keeps the texture it was prepared with until the material itself changes. Going
    // through the materials marks them all as changed.
    for _ in materials.iter_mut() {}
    let mut stage = Stage {
        commands: &mut commands,
        files: &files,
        gltfs: &gltfs,
    };
    match options.scene.as_str() {
        "sewer" => sewer(&mut stage),
        "dungeon" => dungeon(&mut stage),
        "boss" => {
            room(&mut stage);
            stage.creature("jailer", "idle", Vec3::new(0.0, 0.0, -7.4), 0.0);
        }
        "creatures" => creatures(&mut stage),
        "props" => props(&mut stage),
        "crowd" => {
            room(&mut stage);
            let count = options.crowd.map_or(0, |crowd| crowd.creatures);
            for (index, name) in CREATURES.into_iter().cycle().take(count).enumerate() {
                let (row, column) = (index / 8, index % 8);
                let up = if name == "bat" { 1.3 } else { 0.0 };
                let across = (column as f32 - 3.5) * 1.1;
                let at = Vec3::new(across, up, -3.6 - row as f32 * 1.5);
                stage.creature(name, if name == "bat" { "fly" } else { "idle" }, at, 0.2);
            }
        }
        other => panic!("there is no scene {other}"),
    }
}

fn sewer(stage: &mut Stage) {
    let pieces = [
        "straight", "pipes", "passage", "straight", "pipes", "straight",
    ];
    for (index, name) in pieces.iter().enumerate() {
        stage.piece("sewer", name, Vec3::Z * (3.0 - 4.0 * index as f32), 0.0);
    }
    stage.piece("sewer", "end", Vec3::Z * -21.0, 0.0);
    for (name, x, y, z) in [
        ("pipe_run", -2.4, 1.0, -5.0),
        ("ladder", -2.4, 0.0, -7.0),
        ("nest", -2.1, 1.75, -4.6),
        ("fungus", -1.95, 0.0, -9.4),
        ("fungus", 1.9, 0.0, -3.2),
        ("rubble", 1.8, 0.0, -10.4),
        ("barrel", 1.95, 0.0, -11.6),
        ("crate", -1.9, 0.0, -11.5),
    ] {
        stage.piece("sewer", name, Vec3::new(x, y, z), 0.0);
    }
    stage.creature("rat", "run", Vec3::new(-1.5, 0.0, -5.4), 0.5);
    stage.creature("rat", "idle", Vec3::new(1.55, 0.0, -4.6), -0.4);
    stage.creature("roach", "run", Vec3::new(-1.6, 0.0, -4.2), 0.3);
    stage.creature("roach", "idle", Vec3::new(1.5, 0.0, -6.4), -0.7);
    stage.creature("rat", "idle", Vec3::new(4.0, 0.0, -10.73), -0.5);
    stage.creature("worm", "idle", Vec3::new(0.1, -0.22, -5.2), 0.0);
}

fn dungeon(stage: &mut Stage) {
    room(stage);
    stage.creature("skeleton", "walk", Vec3::new(0.2, 0.0, -7.2), 0.0);
    stage.creature("spider", "idle", Vec3::new(-1.3, 0.0, -5.4), 0.3);
    stage.creature("slime", "idle", Vec3::new(1.5, 0.0, -6.4), -0.2);
    stage.creature("bat", "fly", Vec3::new(-0.9, 2.1, -4.6), 0.3);
    stage.creature("chest", "open", Vec3::new(3.7, 0.0, -6.0), -0.5);
}

fn room(stage: &mut Stage) {
    for x in [-4.0, 0.0, 4.0] {
        for z in [2.0, -2.0, -6.0, -10.0] {
            stage.piece("dungeon", "floor", Vec3::new(x, 0.0, z), 0.0);
            stage.piece("dungeon", "ceiling", Vec3::new(x, 3.2, z), 0.0);
        }
    }
    for z in [2.0, -2.0, -6.0, -10.0] {
        let (left, right) = if f32::abs(z + 6.0) < 0.1 {
            ("niche", "doorway")
        } else {
            ("wall", "wall")
        };
        stage.piece("dungeon", left, Vec3::new(-6.0, 0.0, z), FRAC_PI_2);
        stage.piece("dungeon", right, Vec3::new(6.0, 0.0, z), -FRAC_PI_2);
    }
    stage.piece("dungeon", "doorway", Vec3::new(-4.0, 0.0, -12.0), 0.0);
    stage.piece("dungeon", "gate", Vec3::new(-4.0, 0.0, -12.0), 0.0);
    stage.piece("dungeon", "doorway", Vec3::new(0.0, 0.0, -12.0), 0.0);
    stage.piece("dungeon", "door", Vec3::new(0.0, 0.0, -12.0), 0.0);
    stage.piece("dungeon", "doorway", Vec3::new(4.0, 0.0, -12.0), 0.0);
    stage.piece("dungeon", "stairs", Vec3::new(4.0, 0.0, -12.0), 0.0);
    for (name, x, z, turn) in [
        ("column", -2.6, -5.0, 0.0),
        ("column", 2.6, -5.0, 0.0),
        ("column", -2.6, -9.0, 0.0),
        ("column", 2.6, -9.0, 0.0),
        ("brazier", -1.7, -10.6, 0.0),
        ("brazier", 1.7, -10.6, 0.0),
        ("spikes", 0.9, -4.6, 0.0),
        ("sarcophagus", -4.4, -8.4, 0.3),
        ("pot", 3.2, -3.4, 0.0),
        ("pot", 3.6, -3.9, 1.0),
        ("barrel", -3.6, -3.7, 0.0),
        ("crate", -4.3, -4.2, 0.4),
        ("bones", -1.4, -3.5, 0.0),
        ("pedestal", 4.4, -8.2, -0.4),
    ] {
        stage.piece("dungeon", name, Vec3::new(x, 0.0, z), turn);
    }
    stage.piece("dungeon", "banner", Vec3::new(-2.0, 2.8, -12.0), 0.0);
    stage.piece("dungeon", "banner", Vec3::new(2.0, 2.8, -12.0), 0.0);
    stage.piece("dungeon", "potion", Vec3::new(4.4, 0.925, -8.2), 0.0);
}

fn ground(stage: &mut Stage) {
    for x in [-8.0, -4.0, 0.0, 4.0, 8.0] {
        for z in [0.0, -4.0, -8.0] {
            stage.piece("dungeon", "floor", Vec3::new(x, 0.0, z), 0.0);
        }
        stage.piece("dungeon", "wall", Vec3::new(x, 0.0, -9.5), 0.0);
    }
}

fn creatures(stage: &mut Stage) {
    ground(stage);
    for (index, name) in CREATURES.into_iter().enumerate() {
        let (row, column) = (index / 4, index % 4);
        let across = (column as f32 - 1.5) * (1.2 + row as f32 * 0.5);
        let up = if name == "bat" { 1.5 } else { 0.0 };
        let at = Vec3::new(across, up, -4.0 - row as f32 * 2.2);
        stage.creature(name, if name == "bat" { "fly" } else { "idle" }, at, 0.35);
    }
}

fn props(stage: &mut Stage) {
    ground(stage);
    let small = [
        "heart",
        "potion",
        "key",
        "coin",
        "scroll",
        "pot",
        "shards",
        "splinters",
        "fungus",
        "rubble",
    ];
    for (index, name) in small.into_iter().enumerate() {
        let kit = if index < 8 { "dungeon" } else { "sewer" };
        stage.piece(
            kit,
            name,
            Vec3::new((index as f32 - 4.5) * 0.44, 0.35, -1.4),
            0.3,
        );
    }
    let large = [
        "barrel",
        "crate",
        "bones",
        "pedestal",
        "brazier",
        "spikes",
        "sarcophagus",
        "column",
    ];
    for (index, name) in large.into_iter().enumerate() {
        stage.piece(
            "dungeon",
            name,
            Vec3::new((index as f32 - 3.5) * 1.35, 0.0, -6.0),
            0.3,
        );
    }
    stage.piece("dungeon", "banner", Vec3::new(-2.0, 2.9, -9.5), 0.0);
    stage.piece("sewer", "nest", Vec3::new(2.0, 2.3, -9.5), FRAC_PI_2 + PI);
}

fn view(
    window: Single<&Window>,
    options: Res<Options>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    time: Res<Time>,
    camera: Single<(&mut Transform, &mut Projection), With<Camera3d>>,
    mut beams: Query<(&Beam, &mut Transform, &mut SpotLight), Without<Camera3d>>,
    names: Query<&Name>,
    skinned: Query<(), With<SkinnedMesh>>,
    hurtboxes: Query<(&Hurtbox, &GlobalTransform)>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut rays: MeshRayCast,
    mut lean: Local<f32>,
) {
    let size = Vec2::new(window.width(), window.height().max(1.0));
    let aspect = size.x / size.y;
    let cursor = window
        .cursor_position()
        .map_or(Vec2::splat(0.5), |at| at / size);
    let goal = f32::from(keys.pressed(KeyCode::KeyD)) - f32::from(keys.pressed(KeyCode::KeyA));
    *lean += (goal * 0.8 - *lean) * (time.delta_secs() * 6.0).min(1.0);
    let (aim, lean) = options
        .picture
        .as_ref()
        .map_or((cursor, *lean), |picture| (picture.aim, picture.lean));
    if keys.just_pressed(KeyCode::KeyL) {
        ambient.brightness = if ambient.brightness > NIGHT {
            NIGHT
        } else {
            DAY
        };
    }

    let eye = DESIGN_EYE + Vec3::X * lean;
    let (mut place, mut projection) = camera.into_inner();
    place.translation = eye;
    *projection = Projection::custom(WindowProjection { eye, aspect });

    let solid = |entity: Entity| !skinned.contains(entity);
    let settings = MeshRayCastSettings::default().with_filter(&solid);
    let from = eye + LIGHT_AT;
    for (Beam(index), mut beam, mut light) in &mut beams {
        let aim = if options.crowd.is_some() {
            let (seconds, index) = (time.elapsed_secs(), *index as f32);
            let across = (seconds * 0.7 + index * 1.9).sin() * 0.35;
            Vec2::new(
                0.5 + across,
                0.6 + (seconds * 1.1 + index * 2.3).sin() * 0.2,
            )
        } else {
            aim
        };
        let toward = glass_point(aim, aspect) - eye;
        let ray = Ray3d::new(
            eye,
            Dir3::new(toward).expect("the eye is in front of the glass"),
        );
        let wall = rays.cast_ray(ray, &settings).first();
        let wall = wall.map(|(entity, hit)| {
            let name = names.get(*entity).map_or("", Name::as_str);
            (hit.distance, name)
        });
        let body = hurtboxes.iter().filter_map(|(hurtbox, at)| {
            let distance = hurtbox.enters(&at.affine(), ray.origin, *ray.direction)?;
            Some((distance, hurtbox.part.as_str()))
        });
        let hit = body.chain(wall).min_by(|a, b| a.0.total_cmp(&b.0));
        let end = ray.get_point(hit.map_or(10.0, |(distance, _)| distance));
        if let Some((distance, name)) = hit
            && buttons.just_pressed(MouseButton::Left)
        {
            info!("hit {name} at {distance:.2} m");
        }
        *beam = Transform::from_translation(from).looking_at(end, Vec3::Y);
        light.intensity = LUMENS * (from.distance(end) / 3.0).max(1.0);
    }
}

/// Logs the times of the frames between 6 and 16 seconds after the crowd appears.
fn clock(
    time: Res<Time<Real>>,
    options: Res<Options>,
    window: Single<&Window>,
    models: Query<(), With<Clips>>,
    diagnostics: Res<DiagnosticsStore>,
    mut since: Local<f32>,
    mut frames: Local<Vec<f32>>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(crowd) = options.crowd else {
        return;
    };
    if models.iter().count() < crowd.creatures {
        return;
    }
    *since += time.delta_secs();
    // Shaders compile while the first frames are drawn.
    if *since < 6.0 {
        return;
    }
    frames.push(time.delta_secs() * 1000.0);
    if *since < 16.0 {
        return;
    }
    let mean = frames.iter().sum::<f32>() / frames.len() as f32;
    frames.sort_by(f32::total_cmp);
    let at = |part: f32| frames[((frames.len() - 1) as f32 * part) as usize];
    info!(
        "{}x{}, {} creatures, {} lights: mean {mean:.2} ms, median {:.2} ms, 99% {:.2} ms",
        window.physical_width(),
        window.physical_height(),
        crowd.creatures,
        crowd.lights,
        at(0.5),
        at(0.99),
    );
    for pass in diagnostics.iter() {
        if pass.path().as_str().ends_with("elapsed_gpu")
            && let Some(average) = pass.average()
        {
            info!("{} {average:.3} ms", pass.path());
        }
    }
    exit.write(AppExit::Success);
}

fn clips(
    keys: Res<ButtonInput<KeyCode>>,
    mut models: Query<&mut Clips>,
    mut players: Query<&mut AnimationPlayer>,
) {
    if !keys.just_pressed(KeyCode::Space) {
        return;
    }
    for mut clips in &mut models {
        clips.at = (clips.at + 1) % clips.nodes.len();
        clips.heard = 0.0;
        let (name, node) = clips.nodes[clips.at].clone();
        info!("{name}");
        if let Ok(mut player) = players.get_mut(clips.player) {
            player.stop_all();
            player.play(node).repeat();
        }
    }
}

fn save(
    mut commands: Commands,
    options: Res<Options>,
    models: Query<(), With<WorldAssetRoot>>,
    mut frames: Local<u32>,
) {
    let Some(picture) = &options.picture else {
        return;
    };
    if models.is_empty() {
        return;
    }
    *frames += 1;
    // Shaders compile while the first frames are drawn.
    if *frames == 240 {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(picture.path.clone()))
            .observe(
                |_: On<ScreenshotCaptured>, mut exit: MessageWriter<AppExit>| {
                    exit.write(AppExit::Success);
                },
            );
    }
}
