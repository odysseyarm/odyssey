//! The dungeon and the sewer: dark rooms in a random order, and a strong enemy in the last one.

mod effects;
mod group;
mod hurtbox;
mod look;
mod props;
mod rooms;
mod rules;
mod run;
mod sewer;
mod sounds;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use bevy::animation::{AnimatedBy, AnimationTargetId};
use bevy::asset::RenderAssetUsages;
use bevy::asset::io::embedded::EmbeddedAssetRegistry;
use bevy::audio::Volume;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::{EntityCommands, SystemParam};
use bevy::gltf::{Gltf, GltfExtras};
use bevy::image::ImageAddressMode;
use bevy::math::Affine3A;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::picking::mesh_picking::ray_cast::MeshRayCast;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bevy::ui::UiSystems;
use bevy::world_serialization::WorldInstanceReady;
use hurtbox::Hurtbox;
use look::{FLOOR, LANTERN, NIGHT};
use rooms::{Lives, Passed};
use rules::{Event, Part};
use run::{Aimed, Prize};
pub(crate) use run::{ROOMS, Run, Site, THREATS};
use sounds::{Bank, EARS};

use crate::curtain::{self, Curtain};
use crate::flashlight::{self, Flashlights};
use crate::game::Screen;
use crate::mips;
use crate::players::{Hub, LATEST, Mouse, Shot, playing_aims};
use crate::range::look_at;
use crate::scene::{self, Kit};
use crate::settings::Settings;
use crate::sound::Sound;
use crate::trace::Frame;
use crate::ui::Popup;
use crate::window::{Eye, aspect};

const LAYER: usize = 2;
/// Distance of the far wall of a room from the glass.
const BACK: f32 = 12.0;
static FILES: [(&str, &[u8]); 11] = [
    ("dungeon", include_bytes!("../../assets/dungeon.glb")),
    ("jailer", include_bytes!("../../assets/jailer.glb")),
    ("spider", include_bytes!("../../assets/spider.glb")),
    ("bat", include_bytes!("../../assets/bat.glb")),
    ("slime", include_bytes!("../../assets/slime.glb")),
    ("skeleton", include_bytes!("../../assets/skeleton.glb")),
    ("chest", include_bytes!("../../assets/chest.glb")),
    ("sewer", include_bytes!("../../assets/sewer.glb")),
    ("rat", include_bytes!("../../assets/rat.glb")),
    ("roach", include_bytes!("../../assets/roach.glb")),
    ("worm", include_bytes!("../../assets/worm.glb")),
];
/// Seconds in which one clip replaces another.
const BLEND: Duration = Duration::from_millis(150);

/// Pieces of the jailer's room, with their place on the floor and their turn in quarters.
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

/// The files by name, as in `FILES`.
#[derive(Resource)]
struct Models(Vec<(&'static str, Handle<Gltf>)>);

impl Models {
    fn get(&self, name: &str) -> &Handle<Gltf> {
        let model = self.0.iter().find(|(other, _)| *other == name);
        &model.expect("`FILES` lists every model").1
    }

    /// The kit of the site, and then the other one, because the sites share prizes.
    fn kits<'a>(&self, site: Site, gltfs: &'a Assets<Gltf>) -> Option<[&'a Gltf; 2]> {
        let other = match site {
            Site::Dungeon => Site::Sewer,
            Site::Sewer => Site::Dungeon,
        };
        let kit = |site: Site| gltfs.get(self.get(site.name()));
        Some([kit(site)?, kit(other)?])
    }
}

/// A mesh that stops shots. Shots at creatures meet their hurtboxes instead.
#[derive(Component)]
struct Wall;

/// Everything in the room with this number.
#[derive(Component)]
struct Place(usize);

/// Something that appears later in the room. It stands behind the curtain until the room starts, so
/// that the graphics card can draw it by then.
#[derive(Component)]
struct Sample;

/// Where the hurtbox of a creature was in the last moments, because the report of a shot arrives
/// late. The newest place is the last.
#[derive(Component, Default)]
struct Trail(VecDeque<(f32, Affine3A)>);

impl Trail {
    fn at(&self, ago: f32) -> Option<&Affine3A> {
        let (now, _) = self.0.back()?;
        let mut places = self.0.iter().rev();
        let place = places.find(|(then, _)| now - then >= ago);
        place.or(self.0.front()).map(|(_, at)| at)
    }
}

/// What a hurtbox belongs to.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
enum Target {
    Jailer(Part),
    Room(Aimed),
}

#[derive(Component)]
struct Jailer;

/// A model with clips.
#[derive(Component)]
struct Body {
    model: &'static str,
    clips: HashMap<String, AnimationNodeIndex>,
    joints: HashMap<String, Entity>,
    player: Option<Entity>,
    /// The turn of the pose whose clip plays.
    turn: Option<u32>,
    /// The time in the clip up to which its sounds have been played.
    heard: f32,
}

impl Body {
    fn new(model: &'static str) -> Self {
        Self {
            model,
            clips: HashMap::new(),
            joints: HashMap::new(),
            player: None,
            turn: None,
            heard: 0.0,
        }
    }
}

/// The clip that the rules want.
#[derive(Component)]
struct Pose {
    /// Changes when the clip has to start again.
    turn: u32,
    clip: &'static str,
    /// Seconds at the start of the clip that are left out.
    skipped: f32,
    speed: f32,
    repeats: bool,
}

/// Puts pieces of the kits into a room.
struct Pieces<'a, 'w, 's> {
    commands: &'a mut Commands<'w, 's>,
    /// The first one that has a piece gives it.
    kits: [&'a Gltf; 2],
}

impl Pieces<'_, '_, '_> {
    fn put(&mut self, parent: Entity, name: &str, at: Vec3, quarters: f32) -> EntityCommands<'_> {
        let turn = Quat::from_rotation_y(quarters * std::f32::consts::FRAC_PI_2);
        let mut scenes = self
            .kits
            .iter()
            .filter_map(|kit| kit.named_scenes.get(name));
        let scene = scenes.next().expect("one of the kits has the piece");
        let mut piece = self.commands.spawn((
            ChildOf(parent),
            WorldAssetRoot(scene.clone()),
            Transform::from_translation(at).with_rotation(turn),
        ));
        piece.observe(furnish);
        piece
    }
}

/// A broken part that falls to the floor.
#[derive(Component)]
struct Loose {
    velocity: Vec3,
    spin: Vec3,
    radius: f32,
    /// The height of the floor in the space of its parent.
    floor: f32,
    /// It is long, and does not stay on its end.
    tips: bool,
}

/// Something that the rules decided, and where on the screen and in the room.
#[derive(Message)]
struct Happened {
    event: Event,
    shot: Option<(Vec2, Vec3)>,
}

/// Follows an attacker, or the key of the jailer, while the attack can be stopped.
#[derive(Component)]
pub(crate) struct ThreatMark(pub(crate) usize);

/// Closes around the mark with the same number until the attack arrives.
#[derive(Component)]
pub(crate) struct ThreatRing(pub(crate) usize);

/// The strength that the enemies have left, as the width of a bar.
#[derive(Component)]
pub(crate) struct Strength;

/// Holds `Strength`, and shows only while there are enemies.
#[derive(Component)]
pub(crate) struct Trough;

/// Covers the scene between two rooms.
#[derive(Component)]
pub(crate) struct Shade;

/// The edge of the screen, which lights up when the group loses a heart.
#[derive(Component)]
pub(crate) struct Wound;

/// The sounds, until the first game takes them.
#[derive(Resource)]
struct Computed(Option<JoinHandle<Vec<AudioSource>>>);

/// A layer of the music, and how loud it is now.
#[derive(Component)]
struct Music {
    drums: bool,
    level: f32,
}

pub(crate) struct DungeonPlugin;

impl Plugin for DungeonPlugin {
    fn build(&self, app: &mut App) {
        let files = app.world().resource::<EmbeddedAssetRegistry>();
        for (name, bytes) in FILES {
            let path = format!("dungeon/{name}.glb");
            files.insert_asset(PathBuf::new(), Path::new(&path), bytes);
        }
        // The players choose a game first, and the sounds are ready by then.
        let sounds = thread::spawn(Bank::compute);
        app.insert_resource(Computed(Some(sounds)))
            .init_resource::<effects::Shapes>()
            .add_message::<Happened>()
            .add_message::<Passed>()
            .add_systems(OnEnter(Screen::Dungeon), enter)
            .add_systems(
                Update,
                (
                    build,
                    clear_samples.run_if(curtain::open),
                    play,
                    (react, rooms::respond, props::smash, effects::splash),
                    (
                        pose,
                        rooms::follow,
                        rooms::glide,
                        rooms::swing,
                        rooms::raise,
                    ),
                    act,
                    speak,
                    fall,
                    shine,
                    (sewer::flow, effects::drift, score),
                )
                    .chain()
                    .run_if(in_state(Screen::Dungeon)),
            )
            .add_systems(
                PostUpdate,
                (remember, show, rooms::place_tags)
                    .after(TransformSystems::Propagate)
                    // `ui` can have made the nodes again in this frame.
                    .after(UiSystems::Prepare)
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
    mut computed: ResMut<Computed>,
    run: Res<Run>,
    settings: Res<Settings>,
    mut sources: ResMut<Assets<AudioSource>>,
    mut frame: ResMut<Frame>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    let (camera, mut view) = camera.into_inner();
    view.clear_color = ClearColorConfig::Custom(Color::BLACK);
    scene::enter_room(&mut commands.entity(camera), &mut frame, LAYER);
    commands.entity(camera).insert(SpatialListener::new(EARS));
    *ambient = GlobalAmbientLight {
        brightness: NIGHT,
        color: Color::srgb(0.86, 0.92, 1.0),
        ..default()
    };
    if models.is_none() {
        let load = |(name, _)| (name, assets.load(format!("embedded://dungeon/{name}.glb")));
        commands.insert_resource(Models(FILES.into_iter().map(load).collect()));
    }
    let mut start = |bank: &Bank| {
        let site = run.site.name();
        commands.spawn((
            DespawnOnExit(Screen::Dungeon),
            AudioPlayer::new(bank.air(site)),
            PlaybackSettings::LOOP.with_volume(Volume::Linear(settings.loudness())),
        ));
        for (name, drums) in [
            (format!("music_{site}"), false),
            (format!("music_{site}_drums"), true),
        ] {
            commands.spawn((
                DespawnOnExit(Screen::Dungeon),
                Music { drums, level: 0.0 },
                AudioPlayer::new(bank.get(&name)),
                PlaybackSettings::LOOP.with_volume(Volume::SILENT),
            ));
        }
    };
    if let Some(bank) = bank {
        start(&bank);
    } else if let Some(sounds) = computed.0.take() {
        let sounds = sounds.join().expect("the sounds do not depend on input");
        let bank = Bank::new(sounds, &mut sources);
        start(&bank);
        commands.insert_resource(bank);
    }
}

/// Lets the drums join while something attacks.
fn score(
    time: Res<Time>,
    run: Res<Run>,
    settings: Res<Settings>,
    mut layers: Query<(&mut Music, &mut AudioSink)>,
) {
    /// Levels change by this much in a second.
    const SPEED: f32 = 0.7;
    let loud = settings.loudness() * settings.music as f32 / 100.0;
    let tense = run.tense();
    for (mut music, mut sink) in &mut layers {
        let goal = if tense || !music.drums { 1.0 } else { 0.0 };
        let step = SPEED * time.delta_secs();
        music.level += (goal - music.level).clamp(-step, step);
        sink.set_volume(Volume::Linear(music.level * loud));
    }
}

fn build(
    mut commands: Commands,
    models: Res<Models>,
    gltfs: Res<Assets<Gltf>>,
    assets: Res<AssetServer>,
    run: Res<Run>,
    places: Query<(Entity, &Place)>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut curtain: ResMut<Curtain>,
    shapes: Res<effects::Shapes>,
    mut sharpened: Local<bool>,
) {
    let loaded = |(_, model): &(_, Handle<Gltf>)| assets.is_loaded_with_dependencies(model);
    let built = places.iter().any(|(_, place)| place.0 == run.room.number);
    if built || !models.0.iter().all(loaded) {
        return;
    }
    let (Some(jailer), Some(kits)) = (
        gltfs.get(models.get("jailer")),
        models.kits(run.site, &gltfs),
    ) else {
        return;
    };
    if !*sharpened {
        *sharpened = true;
        sharpen(&assets, &mut images, &mut materials);
    }
    curtain.close();
    for (old, _) in &places {
        commands.entity(old).despawn();
    }
    let place = commands.spawn((
        DespawnOnExit(Screen::Dungeon),
        Place(run.room.number),
        Transform::from_xyz(0.0, FLOOR, 0.0),
        Visibility::default(),
    ));
    let place = place.id();
    let mut pieces = Pieces {
        commands: &mut commands,
        kits,
    };
    let ahead = Vec3::new(0.0, -FLOOR, -5.0);
    for prize in Prize::ALL {
        pieces.put(place, prize.piece(), ahead, 0.0).insert(Sample);
    }
    for sample in shapes.samples(&mut materials) {
        pieces.commands.spawn((
            ChildOf(place),
            Sample,
            RenderLayers::layer(LAYER),
            sample,
            Transform::from_translation(ahead),
        ));
    }
    if run.site == Site::Sewer {
        sewer::fill(&mut pieces, place, &run);
        return;
    }
    for x in [-4.0, 0.0, 4.0] {
        for z in [2.0, -2.0, -6.0, -10.0] {
            pieces.put(place, "floor", Vec3::new(x, 0.0, z), 0.0);
            pieces.put(place, "ceiling", Vec3::new(x, 3.2, z), 0.0);
        }
    }
    let Some(fight) = &run.fight else {
        rooms::fill(&mut pieces, place, &run);
        return;
    };
    for (name, at, quarters) in FURNITURE {
        pieces.put(place, name, at, quarters);
    }
    commands
        .spawn((
            ChildOf(place),
            Jailer,
            Body::new("jailer"),
            jailer_pose(fight),
            WorldAssetRoot(jailer.scenes[0].clone()),
            Transform::from_xyz(0.0, 0.0, -fight.away),
        ))
        .observe(furnish)
        .observe(assemble);
}

fn clear_samples(mut commands: Commands, samples: Query<Entity, With<Sample>>) {
    for sample in &samples {
        commands.entity(sample).despawn();
    }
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
    let mut taken: Vec<_> = ids
        .into_iter()
        .filter_map(|id| Some((id, std::mem::take(&mut *images.get_mut(id)?))))
        .collect();
    ComputeTaskPool::get().scope(|tasks| {
        for (_, image) in &mut taken {
            tasks.spawn(async move {
                *image = mips::with_mips(std::mem::take(image));
                image.sampler = mips::sampler(ImageAddressMode::Repeat);
                // Without this, a copy of about 400 MB stays in memory beside the one on the GPU.
                image.asset_usage = RenderAssetUsages::RENDER_WORLD;
            });
        }
    });
    for (id, image) in taken {
        if let Some(mut place) = images.get_mut(id) {
            *place = image;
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
    bodies: Query<(), With<Body>>,
    solid: Query<(), (With<Mesh3d>, Without<SkinnedMesh>)>,
) {
    let furniture = !bodies.contains(ready.entity);
    for part in children.iter_descendants(ready.entity) {
        let mut part_commands = commands.entity(part);
        part_commands.insert(RenderLayers::layer(LAYER));
        if furniture && solid.contains(part) {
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
    mut bodies: Query<(&mut Body, Option<&Lives>)>,
) {
    let Ok((mut body, lives)) = bodies.get_mut(ready.entity) else {
        return;
    };
    let Some(gltf) = gltfs.get(models.get(body.model)) else {
        return;
    };
    let (names, clips): (Vec<_>, Vec<_>) = gltf
        .named_animations
        .iter()
        .map(|(name, clip)| (name.to_string(), clip.clone()))
        .unzip();
    let (graph, nodes) = AnimationGraph::from_clips(clips);
    body.clips = names.into_iter().zip(nodes).collect();
    let graph = graphs.add(graph);
    for part in children.iter_descendants(ready.entity) {
        let Ok((name, extras, plays)) = parts.get(part) else {
            continue;
        };
        if let Some(name) = name {
            body.joints.insert(name.to_string(), part);
        }
        if plays {
            body.player = Some(part);
            commands.entity(part).insert((
                AnimationGraphHandle(graph.clone()),
                AnimationTransitions::new(),
            ));
        }
        let Some(hurtbox) = extras.and_then(|extras| Hurtbox::read(&extras.value)) else {
            continue;
        };
        let target = match lives {
            Some(Lives(id)) => Target::Room(Aimed::Creature {
                id: *id,
                shield: hurtbox.part == "shield",
            }),
            None => Target::Jailer(Part::named(&hurtbox.part)),
        };
        if target == Target::Jailer(Part::Lantern) {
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
        commands
            .entity(part)
            .insert((hurtbox, target, Trail::default()));
    }
}

/// What an aim meets: something with a hurtbox, or the room.
#[derive(SystemParam)]
struct Sight<'w, 's> {
    rays: MeshRayCast<'w, 's>,
    eye: Res<'w, Eye>,
    window: Single<'w, 's, &'static Window>,
    walls: Query<'w, 's, (), With<Wall>>,
    hurtboxes: Query<
        'w,
        's,
        (
            &'static Hurtbox,
            &'static GlobalTransform,
            &'static Target,
            Option<&'static Trail>,
        ),
    >,
}

impl Sight<'_, '_> {
    /// The points on the glass and at the end of the line, and what was there `ago` seconds before
    /// now.
    fn along(&mut self, aim: Vec2, ago: f32) -> (Vec3, Vec3, Option<Target>) {
        let aspect = aspect(&self.window);
        let walls = &self.walls;
        let solid = |entity: Entity| walls.contains(entity);
        let (glass, end, _) = look_at(&mut self.rays, &self.eye, aim, aspect, &solid);
        let from = self.eye.in_scene();
        let line = end - from;
        // In lengths of `line`, so the wall is at 1.
        let hit = self
            .hurtboxes
            .iter()
            .filter_map(|(hurtbox, at, target, trail)| {
                let then = trail.and_then(|trail| trail.at(ago)).copied();
                let far = hurtbox.enters(&then.unwrap_or(at.affine()), from, line)?;
                (far < 1.0).then_some((far, *target))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match hit {
            Some((far, target)) => (glass, from + line * far, Some(target)),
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
    curtain: Res<Curtain>,
    places: Query<&Place>,
    bodies: Query<&Body>,
    mut run: ResMut<Run>,
    mut sight: Sight,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut happened: MessageWriter<Happened>,
    mut passed: MessageWriter<Passed>,
) {
    let built = places.iter().any(|place| place.0 == run.room.number);
    let stands = !bodies.is_empty() && bodies.iter().all(|body| body.player.is_some());
    if !built || !(run.room.started || stands && curtain.is_open()) {
        shots.clear();
        return;
    }
    let players = hub.present(&settings).len();
    let events = run.advance(time.delta_secs(), players);
    let entered = events.contains(&run::Event::Entered);
    if events.contains(&run::Event::Won) {
        sounds.write(Sound::Finish);
    }
    for event in events {
        passed.write(Passed { event, shot: None });
    }
    if entered {
        // What the shots would meet belongs to the last room.
        shots.clear();
        return;
    }
    let Run { fight, group, .. } = &mut *run;
    if let Some(fight) = fight {
        for event in fight.advance(group, time.delta_secs(), players) {
            happened.write(Happened { event, shot: None });
        }
    }
    for shot in shots.read().filter(|shot| shot.counts(&settings)) {
        let (glass, end, target) = sight.along(shot.aim, shot.ago);
        scene::spawn_tracers(
            &mut commands,
            &kit,
            &mut materials,
            scene::Flight::in_room(shot, &sight.eye, hub.color(shot.shooter), LAYER),
            &[scene::straight(glass, end)],
        );
        sounds.write(Sound::Shot);
        let at = Some((shot.aim, end));
        let Run { fight, group, .. } = &mut *run;
        if let Some(fight) = fight {
            let part = match target {
                Some(Target::Jailer(part)) => Some(part),
                _ => None,
            };
            for event in fight.shoot(group, shot.shooter, part, shot.ago) {
                happened.write(Happened { event, shot: at });
            }
        } else {
            let aimed = match target {
                Some(Target::Room(aimed)) => Some(aimed),
                _ => None,
            };
            for event in run.shoot(shot.shooter, aimed, shot.ago) {
                passed.write(Passed { event, shot: at });
            }
        }
    }
}

fn remember(time: Res<Time>, mut trails: Query<(&GlobalTransform, &mut Trail)>) {
    if time.delta().is_zero() {
        // Nothing moves while the game waits, and places of the same time would pile up.
        return;
    }
    let now = time.elapsed_secs();
    for (at, mut trail) in &mut trails {
        trail.0.push_back((now, at.affine()));
        // One place from before that time stays, for a shot between two frames.
        while trail.0.get(1).is_some_and(|(then, _)| now - then > LATEST) {
            trail.0.pop_front();
        }
    }
}

/// Plays sounds at places in the room, which end when the players leave.
#[derive(SystemParam)]
struct Speaker<'w> {
    bank: Res<'w, Bank>,
    settings: Res<'w, Settings>,
    time: Res<'w, Time>,
}

impl Speaker<'_> {
    fn play(&self, commands: &mut Commands, sound: &str, at: Vec3) {
        let (now, volume) = (self.time.elapsed_secs(), self.settings.loudness());
        commands.spawn((
            DespawnOnExit(Screen::Dungeon),
            sounds::placed(self.bank.get(sound), at, now, volume),
        ));
    }
}

fn react(
    mut commands: Commands,
    mut happened: MessageReader<Happened>,
    speaker: Speaker,
    hub: Res<Hub>,
    jailer: Single<(&Body, &GlobalTransform), With<Jailer>>,
    places: Query<&GlobalTransform>,
    children: Query<&Children>,
    hurtboxes: Query<(), With<Hurtbox>>,
    mut sounds: MessageWriter<Sound>,
    mut next: ResMut<NextState<Screen>>,
) {
    let (jailer, place) = *jailer;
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
            speaker.play(&mut commands, sound, at);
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
                    floor: FLOOR,
                    tips: false,
                };
                dropped = release(&format!("lock_{index}")).zip(Some(loose));
            }
            Event::CageOpened => {
                let loose = Loose {
                    velocity: Vec3::new(0.9, 1.8, 1.4),
                    spin: Vec3::new(3.0, 0.5, -2.5),
                    radius: 0.22,
                    floor: FLOOR,
                    tips: false,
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

const fn jailer_pose(fight: &rules::Fight) -> Pose {
    Pose {
        turn: fight.turn,
        clip: fight.act.clip(),
        skipped: fight.act.skipped(),
        speed: fight.speed,
        repeats: fight.act.repeats(),
    }
}

fn pose(run: Res<Run>, jailer: Single<(&mut Pose, &mut Transform), With<Jailer>>) {
    let (mut pose, mut at) = jailer.into_inner();
    if let Some(fight) = &run.fight {
        at.translation.z = -fight.away;
        *pose = jailer_pose(fight);
    }
}

/// Starts the clip of a pose.
fn act(
    mut bodies: Query<(&mut Body, &Pose)>,
    mut players: Query<(&mut AnimationPlayer, &mut AnimationTransitions)>,
) {
    for (mut body, pose) in &mut bodies {
        if body.turn == Some(pose.turn) {
            continue;
        }
        let player = body.player.and_then(|player| players.get_mut(player).ok());
        let Some((mut player, mut transitions)) = player else {
            continue;
        };
        let clip = body.clips[pose.clip];
        let blend = if body.turn.is_some() {
            BLEND
        } else {
            Duration::ZERO
        };
        let playing = transitions.play(&mut player, clip, blend);
        if pose.repeats {
            playing.repeat();
        }
        playing.set_speed(pose.speed);
        playing.seek_to(pose.skipped);
        body.turn = Some(pose.turn);
        body.heard = pose.skipped;
    }
}

fn speak(
    mut commands: Commands,
    speaker: Speaker,
    mut bodies: Query<(&mut Body, &Pose, &GlobalTransform)>,
    players: Query<&AnimationPlayer>,
) {
    for (mut body, pose, at) in &mut bodies {
        let playing = body.player.and_then(|player| {
            let clip = body.clips.get(pose.clip)?;
            players.get(player).ok()?.animation(*clip)
        });
        let Some(playing) = playing else { continue };
        let (from, now) = (body.heard, playing.seek_time());
        body.heard = now;
        for sound in sounds::cues(body.model, pose.clip, from, now) {
            speaker.play(&mut commands, sound, at.translation() + Vec3::Y);
        }
    }
}

fn fall(time: Res<Time>, mut parts: Query<(&mut Loose, &mut Transform)>) {
    let seconds = time.delta_secs();
    for (mut loose, mut at) in &mut parts {
        loose.velocity.y -= 9.8 * seconds;
        at.translation += loose.velocity * seconds;
        at.rotate(Quat::from_scaled_axis(loose.spin * seconds));
        let rest = loose.floor + loose.radius;
        if at.translation.y < rest {
            at.translation.y = rest;
            loose.velocity *= Vec3::new(0.6, -0.35, 0.6);
            loose.spin *= 0.5;
            if loose.tips {
                let end = at.rotation * Vec3::Y;
                let flat = end.with_y(0.0).normalize_or(Vec3::X);
                let turn = Quat::from_rotation_arc(end, flat);
                at.rotation = Quat::IDENTITY.slerp(turn, (8.0 * seconds).min(1.0)) * at.rotation;
            }
        }
    }
}

fn shine(
    mut commands: Commands,
    hub: Res<Hub>,
    mouse: Res<Mouse>,
    settings: Res<Settings>,
    run: Res<Run>,
    mut sight: Sight,
    mut lights: Flashlights,
) {
    let ends = playing_aims(&hub, &mouse, &settings)
        .into_iter()
        .map(|(shooter, aim)| (shooter, sight.along(aim, 0.0).1))
        .collect();
    let eye = sight.eye.in_scene();
    flashlight::shine(
        &mut commands,
        &mut lights,
        eye,
        ends,
        run.group.beam(),
        LAYER,
        Screen::Dungeon,
    );
}

/// Shows the state of the run in the nodes that `ui` made.
fn show(
    run: Res<Run>,
    eye: Res<Eye>,
    window: Single<&Window>,
    places: Query<&Place>,
    targets: Query<(&Target, &GlobalTransform)>,
    marks: Query<(&ThreatMark, &mut Node, &mut Visibility)>,
    rings: Query<(&ThreatRing, &mut Node), Without<ThreatMark>>,
    bars: Query<&mut Node, (With<Strength>, Without<ThreatMark>, Without<ThreatRing>)>,
    troughs: Query<&mut Visibility, (With<Trough>, Without<ThreatMark>)>,
    edges: Query<&mut BorderColor, With<Wound>>,
    shades: Query<&mut BackgroundColor, With<Shade>>,
) {
    let mut threats: Vec<_> = run
        .threats()
        .map(|(at, left)| (at + Vec3::Y * FLOOR, left))
        .collect();
    if let Some(left) = run.fight.as_ref().and_then(rules::Fight::warning) {
        let key = targets
            .iter()
            .filter(|(target, _)| **target == Target::Jailer(Part::Key));
        let (sum, count) = key.fold((Vec3::ZERO, 0.0), |(sum, count), (_, at)| {
            (sum + at.translation(), count + 1.0)
        });
        threats.push((sum / f32::max(count, 1.0), left));
    }
    let aspect = aspect(&window);
    for (mark, mut node, mut visibility) in marks {
        let threat = threats.get(mark.0);
        if let Some((at, _)) = threat {
            // An attacker beside the screen still shows on which side it is.
            let at = eye.sees(*at, aspect);
            let at = at.clamp(Vec2::splat(0.05), Vec2::splat(0.95));
            (node.left, node.top) = (percent(at.x * 100.0), percent(at.y * 100.0));
        }
        visibility.set_if_neq(if threat.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    for (ring, mut node) in rings {
        let size = 14.0 + 22.0 * threats.get(ring.0).map_or(0.0, |(_, left)| *left);
        (node.width, node.height) = (vh(size), vh(size));
        (node.left, node.top) = (vh(-size / 2.0), vh(-size / 2.0));
    }
    let strength = run.strength();
    for mut node in bars {
        node.width = percent(strength.unwrap_or_default() * 100.0);
    }
    for mut visibility in troughs {
        visibility.set_if_neq(if strength.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
    for mut edge in edges {
        *edge = BorderColor::from(crate::theme::DANGER_INK.with_alpha(run.group.wound));
    }
    let built = places.iter().any(|place| place.0 == run.room.number);
    for mut shade in shades {
        let dark = if built { run.shade() } else { 1.0 };
        shade.0 = Color::BLACK.with_alpha(dark);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce as _;

    use super::sounds::tests::json;
    use super::*;

    #[test]
    fn the_jailer_has_every_part_that_the_code_names() {
        let model = json("jailer");
        let nodes = model["nodes"].as_array().unwrap();
        for name in ["lock_0", "lock_1", "lock_2", "cage", "glow", "lantern"] {
            assert!(nodes.iter().any(|node| node["name"] == name), "{name}");
        }
        let mut missing = vec![Part::Cage, Part::Head, Part::Key, Part::Lantern, Part::Body];
        missing.extend([0, 1, 2].map(Part::Lock));
        for extras in nodes.iter().filter_map(|node| node.get("extras")) {
            let hurtbox = Hurtbox::read(&extras.to_string()).unwrap();
            let (name, part) = (hurtbox.part.as_str(), Part::named(&hurtbox.part));
            // Every name that `Part` doesn't know is the body.
            let body = matches!(name, "body" | "arm" | "leg");
            assert_eq!(part == Part::Body, body, "{name}");
            missing.retain(|other| *other != part);
        }
        assert_eq!(missing, []);
    }

    #[test]
    fn a_trail_does_not_grow_while_the_clock_stands() {
        let mut world = World::new();
        world.init_resource::<Time>();
        let hurtbox = world.spawn((GlobalTransform::IDENTITY, Trail::default()));
        let hurtbox = hurtbox.id();
        for (step, places) in [(10, 1), (10, 2), (0, 2), (0, 2), (10, 3)] {
            let mut time = world.resource_mut::<Time>();
            time.advance_by(Duration::from_millis(step));
            world.run_system_once(remember).unwrap();
            assert_eq!(world.get::<Trail>(hurtbox).unwrap().0.len(), places);
        }
    }

    #[test]
    fn a_sound_that_repeats_changes_its_speed_a_little() {
        let mut world = World::new();
        let bank = Bank::new(Bank::compute(), &mut Assets::default());
        world.insert_resource(bank);
        world.insert_resource(Settings::default());
        world.init_resource::<Time>();
        let hit = |mut commands: Commands, speaker: Speaker| {
            speaker.play(&mut commands, "stone_hit", Vec3::ZERO);
        };
        for _ in 0..100 {
            let mut time = world.resource_mut::<Time>();
            time.advance_by(Duration::from_millis(170));
            world.run_system_once(hit).unwrap();
        }
        let mut playing = world.query::<&PlaybackSettings>();
        let mut speeds: Vec<_> = playing.iter(&world).map(|sound| sound.speed).collect();
        let few = 0.94..=1.06;
        assert!(speeds.iter().all(|speed| few.contains(speed)), "{speeds:?}");
        speeds.sort_by(f32::total_cmp);
        speeds.dedup();
        assert!(speeds.len() > 50, "{speeds:?}");
    }
}
