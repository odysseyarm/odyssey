//! The lagoon, and everything that moves in it.

use bevy::anti_alias::smaa::Smaa;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraMainTextureUsages, Hdr};
use bevy::light::{EnvironmentMapLight, NotShadowCaster, Skybox};
use bevy::pbr::ScreenSpaceAmbientOcclusion;
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::render_resource::TextureUsages;
use bevy::solari::scene::RaytracingMesh3d;

use crate::game::Screen;
use crate::optics::{Path, SEABED_Y, WATER_Y};
use crate::players::{Hub, Shooter, Shot};
use crate::rules::{BAFFLES, Kind, PILLARS, Target};
use crate::settings::Settings;
use crate::trace::{Frame, SUN, Supported};
use crate::window::{DESIGN_EYE, Eye, WindowProjection, aspect};

const TRACER_SPEED: f32 = 45.0;
/// Seconds from the head of a tracer to its tail.
const TRACER_TAIL: f32 = 0.031;
const TRACER_RADIUS: f32 = 0.006;
/// A bullet hole appears at once, so a tracer to a far target has to hurry. Seconds beyond the
/// glass.
const TRACER_LONGEST: f32 = 0.12;
/// Smallest apparent size of a far tracer, next to its size at the glass. Its real size would be
/// thinner than a pixel.
const TRACER_THINNEST: f32 = 0.25;
/// Dim enough to keep the player's color. The core inside is bright enough to turn white and bloom.
const TRACER_GLOW: f32 = 2.5;
const TRACER_CORE_GLOW: f32 = 30.0;

#[derive(Resource)]
#[cfg_attr(test, derive(Default))]
pub(crate) struct Kit {
    ball: Handle<Mesh>,
    block: Handle<Mesh>,
    streak: Handle<Mesh>,
    targets: [Handle<StandardMaterial>; 4],
    /// Bands of the plate, from the edge in.
    bands: [Handle<StandardMaterial>; 5],
}

impl Kit {
    fn target(&self, kind: Kind) -> Handle<StandardMaterial> {
        self.targets[match kind {
            Kind::Float | Kind::Plate => 0,
            Kind::Sunk => 1,
            Kind::Lean => 2,
            Kind::Mirror => 3,
        }]
        .clone()
    }
}

#[derive(Component)]
pub(crate) struct TargetBody {
    pub(crate) id: u32,
    radius: f32,
    age: f32,
    leaving: bool,
}

impl TargetBody {
    const fn new(id: u32, radius: f32) -> Self {
        Self {
            id,
            radius,
            age: 0.0,
            leaving: false,
        }
    }
}

#[derive(Component)]
struct Shard {
    velocity: Vec3,
    age: f32,
}

/// One straight piece of a tracer's path.
#[derive(Component)]
struct Tracer {
    from: Vec3,
    to: Vec3,
    /// Seconds until the bullet is at `from`. Negative after that.
    wait: f32,
    speed: f32,
    radius: f32,
}

/// Water for GPUs that cannot trace rays.
#[derive(Component)]
struct PlainWater;

/// The gate at the back. It lights up while the game is connected to Odyssey Desktop.
#[derive(Component)]
struct Gate;

/// Shows one connected tracker, turned the way the real one is.
#[derive(Component)]
struct Beacon(Shooter);

fn ambient() -> GlobalAmbientLight {
    GlobalAmbientLight {
        brightness: 900.0,
        ..default()
    }
}

/// Takes the camera to a place outside the lagoon, which only the plain renderer draws. What else
/// a place changes on the camera and the light, `leave_room` puts back.
pub(crate) fn enter_room(camera: &mut EntityCommands, frame: &mut Frame, layer: usize) {
    // The ray tracer knows only the lagoon.
    frame.wipe = 0.0;
    camera.insert((
        RenderLayers::layer(layer),
        ScreenSpaceAmbientOcclusion::default(),
        Smaa::default(),
    ));
}

/// Takes the camera back to the lagoon.
fn leave_room(
    mut commands: Commands,
    camera: Single<(Entity, &mut Camera), With<Camera3d>>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    let (camera, mut view) = camera.into_inner();
    view.clear_color = ClearColorConfig::Default;
    commands.entity(camera).remove::<(
        RenderLayers,
        ScreenSpaceAmbientOcclusion,
        bevy::core_pipeline::prepass::DepthPrepass,
        bevy::core_pipeline::prepass::NormalPrepass,
        Smaa,
        Skybox,
        GeneratedEnvironmentMapLight,
        EnvironmentMapLight,
        DistanceFog,
        SpatialListener,
    )>();
    *ambient = self::ambient();
}

pub(crate) struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ClearColor(Color::srgb(0.62, 0.55, 0.60)))
            .insert_resource(ambient())
            .add_systems(Startup, setup)
            .add_systems(
                Update,
                (
                    move_camera,
                    animate_water.run_if(|screen: Res<State<Screen>>| screen.traits().lagoon),
                    animate_targets,
                    animate_shards,
                    animate_tracers,
                ),
            )
            .add_systems(Update, (light_gate, show_beacons))
            .add_systems(OnExit(Screen::Range), leave_room)
            .add_systems(OnExit(Screen::Shotgun), leave_room)
            .add_systems(OnExit(Screen::Dungeon), leave_room);
    }
}

fn solid(meshes: &mut Assets<Mesh>, mesh: impl Into<Mesh>) -> Handle<Mesh> {
    let mesh = mesh.into();
    // Ray tracing needs tangents on every mesh. All of these are primitives, which have UVs.
    meshes.add(
        mesh.with_generated_tangents()
            .expect("primitives have normals and UVs"),
    )
}

fn paint(color: Color, roughness: f32, metallic: f32) -> StandardMaterial {
    StandardMaterial {
        base_color: color,
        // The ray tracer exposes glow too, so both renderers show the same brightness.
        emissive_exposure_weight: 1.0,
        perceptual_roughness: roughness,
        metallic,
        ..default()
    }
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let kit = Kit {
        ball: solid(&mut meshes, Sphere::new(1.0).mesh().uv(48, 32)),
        block: solid(&mut meshes, Cuboid::from_length(1.0)),
        streak: solid(&mut meshes, Cylinder::new(1.0, 1.0)),
        targets: [
            paint(Color::srgb(0.95, 0.27, 0.16), 0.35, 0.0),
            paint(Color::srgb(0.98, 0.78, 0.12), 0.4, 0.0),
            paint(Color::srgb(0.10, 0.66, 0.62), 0.35, 0.0),
            paint(Color::srgb(1.0, 0.78, 0.36), 0.12, 1.0),
        ]
        .map(|material| materials.add(material)),
        bands: [
            Color::srgb(0.93, 0.90, 0.84),
            Color::srgb(0.09, 0.10, 0.12),
            Color::srgb(0.10, 0.50, 0.56),
            Color::srgb(0.86, 0.24, 0.17),
            Color::srgb(0.98, 0.78, 0.12),
        ]
        .map(|color| materials.add(paint(color, 0.5, 0.0))),
    };
    let stone = materials.add(paint(Color::srgb(0.90, 0.84, 0.75), 0.85, 0.0));
    let sand = materials.add(paint(Color::srgb(0.84, 0.73, 0.54), 0.95, 0.0));
    let coral = materials.add(paint(Color::srgb(0.88, 0.36, 0.28), 0.8, 0.0));
    let teal = materials.add(paint(Color::srgb(0.10, 0.44, 0.48), 0.6, 0.0));
    let leaf = materials.add(paint(Color::srgb(0.13, 0.33, 0.20), 0.7, 0.0));
    let steel = materials.add(paint(Color::srgb(0.92, 0.90, 0.88), 0.08, 1.0));
    let cone = solid(&mut meshes, Cone::new(1.0, 2.0));

    let mut put = |mesh: &Handle<Mesh>, material: &Handle<StandardMaterial>, at: Transform| {
        commands.spawn((
            Mesh3d(mesh.clone()),
            RaytracingMesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            at,
        ));
    };
    let boxed =
        |center: Vec3, half: Vec3| Transform::from_translation(center).with_scale(half * 2.0);
    for (center, half) in PILLARS {
        put(&kit.block, &stone, boxed(center, half));
        put(
            &kit.block,
            &coral,
            boxed(center + Vec3::Y * 1.03, Vec3::new(0.11, 0.03, 0.11)),
        );
    }
    for (center, half) in BAFFLES {
        put(&kit.block, &teal, boxed(center, half));
        // Trim stays inside the outline that stops shots.
        for edge in [-1.0, 1.0] {
            let at = center + Vec3::new(0.0, edge * (half.y - 0.02), half.z);
            put(
                &kit.block,
                &coral,
                boxed(at, Vec3::new(half.x, 0.02, 0.012)),
            );
        }
        for slat in -3..=3 {
            let at = center + Vec3::new(slat as f32 * 0.115, 0.0, half.z);
            put(
                &kit.block,
                &teal,
                boxed(at, Vec3::new(0.035, half.y - 0.04, 0.012)),
            );
        }
    }
    put(
        &kit.block,
        &sand,
        boxed(
            Vec3::new(0.0, SEABED_Y - 0.5, -48.0),
            Vec3::new(80.0, 0.5, 48.0),
        ),
    );
    // Stepped terraces on both sides lead the eye to the gate.
    for side in [-1.0, 1.0] {
        for step in 0..6 {
            let i = step as f32;
            let half = Vec3::new(0.9, 0.55 + 0.16 * i, 0.8);
            let center = Vec3::new(side * (3.4 + 0.35 * i), WATER_Y - 0.25, -5.0 - 2.1 * i);
            put(
                &kit.block,
                if step % 2 == 0 { &stone } else { &coral },
                boxed(center, half),
            );
            let top = center + Vec3::Y * half.y;
            if step % 2 == 0 {
                put(
                    &kit.ball,
                    &coral,
                    Transform::from_translation(top).with_scale(Vec3::splat(0.5)),
                );
                put(
                    &kit.ball,
                    &steel,
                    Transform::from_translation(top + Vec3::Y * 0.54).with_scale(Vec3::splat(0.06)),
                );
            } else {
                for (x, tall) in [(-0.5, 0.42), (0.0, 0.62), (0.5, 0.36)] {
                    put(
                        &cone,
                        &leaf,
                        Transform::from_translation(top + Vec3::new(x, tall, 0.2))
                            .with_scale(Vec3::new(0.15, tall, 0.15)),
                    );
                }
            }
        }
        put(
            &kit.ball,
            &steel,
            Transform::from_xyz(side * 1.55, 0.02, -8.2).with_scale(Vec3::splat(0.42)),
        );
    }
    for i in 0..26 {
        let a = i as f32;
        let at = Vec3::new((a * 2.39).sin() * 3.6, SEABED_Y, -0.7 - (a * 0.31) % 6.5);
        let size = 0.06 + 0.16 * (a * 1.7).sin().abs();
        let material = [&stone, &coral, &teal][i % 3];
        put(
            &kit.ball,
            material,
            Transform::from_translation(at).with_scale(Vec3::new(size * 1.5, size, size * 1.2)),
        );
    }

    let ring = Torus {
        minor_radius: 0.11,
        major_radius: 1.5,
    };
    let gate = solid(
        &mut meshes,
        ring.mesh().minor_resolution(32).major_resolution(128),
    );
    commands.spawn((
        Mesh3d(gate.clone()),
        RaytracingMesh3d(gate),
        MeshMaterial3d(materials.add(paint(Color::srgb(0.9, 0.86, 0.8), 0.5, 0.0))),
        Transform::from_xyz(0.0, 0.55, -13.0)
            .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
        Gate,
    ));
    let mut water = |mesh: Mesh, color: Color, at: Transform| {
        commands.spawn((
            Mesh3d(meshes.add(mesh)),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: color,
                alpha_mode: AlphaMode::Blend,
                unlit: true,
                ..default()
            })),
            at,
            NotShadowCaster,
            PlainWater,
        ));
    };
    water(
        Plane3d::new(Vec3::Y, Vec2::new(80.0, 48.0)).into(),
        Color::srgba(0.36, 0.66, 0.66, 0.9),
        Transform::from_xyz(0.0, WATER_Y, -48.0),
    );
    // The cut face of the water, just behind the screen.
    water(
        Rectangle::new(160.0, WATER_Y - SEABED_Y).into(),
        Color::srgba(0.10, 0.58, 0.55, 0.82),
        Transform::from_xyz(0.0, f32::midpoint(WATER_Y, SEABED_Y), -0.02),
    );
    commands.spawn((
        DirectionalLight {
            illuminance: 9_000.0,
            color: Color::srgb(1.0, 0.86, 0.68),
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_translation(SUN).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Camera3d::default(),
        Hdr,
        Msaa::Off,
        Bloom::NATURAL,
        CameraMainTextureUsages::default().with(TextureUsages::STORAGE_BINDING),
        Projection::custom(WindowProjection {
            eye: DESIGN_EYE,
            aspect: 16.0 / 9.0,
        }),
        Transform::from_translation(DESIGN_EYE),
    ));
    commands.insert_resource(kit);
}

fn move_camera(
    eye: Res<Eye>,
    window: Single<&Window>,
    camera: Single<(&mut Transform, &mut Projection), With<Camera3d>>,
) {
    let (mut transform, mut projection) = camera.into_inner();
    transform.translation = eye.in_scene();
    *projection = Projection::custom(WindowProjection {
        eye: eye.position,
        aspect: aspect(&window),
    });
}

fn animate_water(
    time: Res<Time>,
    settings: Res<Settings>,
    supported: Res<Supported>,
    mut frame: ResMut<Frame>,
    mut water: Query<&mut Visibility, With<PlainWater>>,
) {
    let seconds = time.delta_secs();
    frame.time += seconds;
    frame.samples = settings.samples;
    frame.waves = if settings.reduced_motion { 0.35 } else { 1.0 };
    for ripple in &mut frame.ripples {
        ripple.z += seconds;
    }
    // The frame wipes from one renderer to the other, so the difference is easy to see.
    let goal = if supported.0 && settings.ray_tracing {
        1.0
    } else {
        0.0
    };
    let step = if settings.reduced_motion {
        1.0
    } else {
        seconds / 0.9
    };
    frame.wipe += (goal - frame.wipe).clamp(-step, step);
    let plain = frame.wipe < 1.0;
    // Drawn after the traced part, it would cover it, so it waits until the wipe is done.
    let shown = if plain && frame.wipe <= 0.0 {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    for mut part in &mut water {
        *part = shown;
    }
}

pub(crate) fn spawn_target(commands: &mut Commands, kit: &Kit, target: Target) {
    let mut body = commands.spawn((
        Transform::from_translation(target.center).with_scale(Vec3::splat(0.001)),
        Visibility::default(),
        TargetBody::new(target.id, target.radius),
    ));
    if target.kind != Kind::Plate {
        body.insert((
            Mesh3d(kit.ball.clone()),
            RaytracingMesh3d(kit.ball.clone()),
            MeshMaterial3d(kit.target(target.kind)),
        ));
        return;
    }
    body.with_children(|plate| {
        for (index, band) in kit.bands.iter().enumerate() {
            let i = index as f32;
            let radius = 1.0 - 0.2 * i;
            plate.spawn((
                Mesh3d(kit.streak.clone()),
                RaytracingMesh3d(kit.streak.clone()),
                MeshMaterial3d(band.clone()),
                Transform::from_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2))
                    .with_scale(Vec3::new(radius, 0.02 + 0.01 * i, radius)),
            ));
        }
    });
}

pub(crate) fn release_target(bodies: &mut Query<(Entity, &mut TargetBody)>, id: u32) {
    for (_, mut body) in bodies.iter_mut().filter(|(_, body)| body.id == id) {
        body.leaving = true;
        body.age = 0.0;
    }
}

pub(crate) fn burst(
    commands: &mut Commands,
    kit: &Kit,
    bodies: &Query<(Entity, &mut TargetBody)>,
    target: Target,
) {
    for (entity, _) in bodies.iter().filter(|(_, body)| body.id == target.id) {
        // Two players can hit it in one frame.
        commands.entity(entity).try_despawn();
    }
    for i in 0..14 {
        let a = i as f32 * 2.4;
        let up = 1.0 - 2.0 * (i as f32 + 0.5) / 14.0;
        let around = (1.0 - up * up).sqrt();
        let dir = Vec3::new(a.cos() * around, up, a.sin() * around);
        commands.spawn((
            Mesh3d(kit.ball.clone()),
            RaytracingMesh3d(kit.ball.clone()),
            MeshMaterial3d(kit.target(target.kind)),
            Transform::from_translation(target.center + dir * target.radius * 0.6)
                .with_scale(Vec3::splat(target.radius * 0.24)),
            Shard {
                velocity: dir * 1.7 + Vec3::Y * 1.1,
                age: 0.0,
            },
        ));
    }
}

/// The part of a shot's path up to where it enters the water.
pub(crate) fn above_water(path: &Path) -> Vec<Vec3> {
    let dry = |(index, point): &(usize, &Vec3)| *index < 2 || point.y >= WATER_Y - 1e-3;
    let points = path.points.iter().enumerate().take_while(dry);
    points.map(|(_, point)| *point).collect()
}

/// The path of a shot that does not bend. It has short legs near the glass, where the tracer looks
/// thick, and long ones far away.
pub(crate) fn straight(glass: Vec3, end: Vec3) -> [Vec3; 6] {
    [0.0, 0.03, 0.08, 0.2, 0.45, 1.0].map(|part| glass.lerp(end, part))
}

pub(crate) struct Flight {
    /// Start of the tracer, if the gun's position is known.
    pub(crate) from: Option<Vec3>,
    pub(crate) eye: Vec3,
    pub(crate) color: Color,
    /// Meters per world unit and the render layer, outside the lagoon.
    pub(crate) range: Option<(f32, usize)>,
}

impl Flight {
    /// Of a shot outside the lagoon.
    pub(crate) fn in_room(shot: &Shot, eye: &Eye, color: Color, layer: usize) -> Self {
        Self {
            from: shot.from.map(|from| from * eye.unit),
            eye: eye.in_scene(),
            color,
            range: Some((eye.unit, layer)),
        }
    }
}

/// Draws a tracer along each of the `paths` of one shot, which start at the glass.
pub(crate) fn spawn_tracers(
    commands: &mut Commands,
    kit: &Kit,
    materials: &mut Assets<StandardMaterial>,
    flight: Flight,
    paths: &[impl AsRef<[Vec3]>],
) {
    let Flight { eye, color, .. } = flight;
    let (unit, layer) = flight.range.unwrap_or((1.0, 0));
    let shell = materials.add(StandardMaterial {
        base_color: Color::LinearRgba((color.to_linear() * TRACER_GLOW).with_alpha(1.0)),
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        ..default()
    });
    let core = materials.add(StandardMaterial {
        base_color: Color::LinearRgba(color.to_linear() * TRACER_CORE_GLOW),
        unlit: true,
        alpha_mode: AlphaMode::Add,
        // Drawn after every shell, which would cover it.
        depth_bias: 50.0,
        ..default()
    });
    for path in paths.iter().map(AsRef::as_ref) {
        let glass = path[0];
        // Without a tracked position, start below the eye: a line from the eye itself looks like a dot.
        let below = Vec3::new(glass.x * 0.4, eye.y - 0.42 * unit, 0.7 * unit);
        let muzzle = flight.from.unwrap_or(below);
        let mut points = approach(muzzle, glass, path[1]);
        let bends = points.len() - 1;
        points.extend(&path[1..]);
        let speed = TRACER_SPEED * unit;
        let beyond: f32 = path.windows(2).map(|leg| leg[0].distance(leg[1])).sum();
        let far_speed = if flight.range.is_some() {
            speed.max(beyond / TRACER_LONGEST)
        } else {
            speed
        };
        let mut wait = 0.0;
        for (index, leg) in points.windows(2).enumerate() {
            let speed = if index < bends { speed } else { far_speed };
            let away = eye.distance(leg[0].midpoint(leg[1])) / eye.distance(glass).max(0.01);
            let wide = if flight.range.is_some() {
                unit * (away * TRACER_THINNEST).max(1.0)
            } else {
                1.0
            };
            for (material, radius) in [(&shell, TRACER_RADIUS), (&core, TRACER_RADIUS * 0.35)] {
                commands.spawn((
                    Mesh3d(kit.streak.clone()),
                    MeshMaterial3d(material.clone()),
                    Transform::from_scale(Vec3::ZERO),
                    NotShadowCaster,
                    RenderLayers::layer(layer),
                    Tracer {
                        from: leg[0],
                        to: leg[1],
                        wait,
                        speed,
                        radius: radius * wide,
                    },
                ));
            }
            wait += leg[0].distance(leg[1]) / speed;
        }
    }
}

/// A curve from the gun to the glass that arrives in the direction of the scored line, which
/// starts at `glass` and passes through `next`. What the player sees beyond the glass is exact.
fn approach(muzzle: Vec3, glass: Vec3, next: Vec3) -> Vec<Vec3> {
    const STEPS: u8 = 12;
    let back = (glass - next).normalize_or(Vec3::Z);
    let bend = glass + back * muzzle.distance(glass) * 0.4;
    (0..=STEPS)
        .map(|step| {
            let t = f32::from(step) / f32::from(STEPS);
            muzzle.lerp(bend, t).lerp(bend.lerp(glass, t), t)
        })
        .collect()
}

fn animate_targets(
    mut commands: Commands,
    time: Res<Time>,
    settings: Res<Settings>,
    mut bodies: Query<(Entity, &mut TargetBody, &mut Transform)>,
) {
    for (entity, mut body, mut transform) in &mut bodies {
        body.age += time.delta_secs();
        let t = (body.age / 0.3).min(1.0);
        let grown = if settings.reduced_motion {
            1.0
        } else {
            1.0 + 2.7 * (t - 1.0).powi(3) + 1.7 * (t - 1.0).powi(2)
        };
        let size = if body.leaving { 1.0 - t } else { grown };
        transform.scale = Vec3::splat((body.radius * size).max(0.001));
        if body.leaving && t >= 1.0 {
            commands.entity(entity).despawn();
        }
    }
}

fn animate_shards(
    mut commands: Commands,
    time: Res<Time>,
    mut frame: ResMut<Frame>,
    mut shards: Query<(Entity, &mut Shard, &mut Transform)>,
) {
    let seconds = time.delta_secs();
    for (index, (entity, mut shard, mut transform)) in shards.iter_mut().enumerate() {
        shard.age += seconds;
        shard.velocity.y -= 5.5 * seconds;
        let before = transform.translation.y;
        transform.translation += shard.velocity * seconds;
        if before > WATER_Y && transform.translation.y <= WATER_Y {
            shard.velocity *= 0.25;
            if index % 4 == 0 {
                frame.splash(transform.translation, 0.12);
            }
        }
        if shard.age > 1.6 || transform.translation.y < SEABED_Y {
            commands.entity(entity).despawn();
        }
    }
}

fn animate_tracers(
    mut commands: Commands,
    time: Res<Time>,
    mut tracers: Query<(Entity, &mut Tracer, &mut Transform)>,
) {
    for (entity, mut tracer, mut transform) in &mut tracers {
        tracer.wait -= time.delta_secs();
        let span = tracer.to - tracer.from;
        let length = span.length();
        let head = -tracer.wait * tracer.speed;
        let tail = head - TRACER_TAIL * tracer.speed;
        if tail >= length {
            commands.entity(entity).despawn();
            continue;
        }
        if head <= 0.0 {
            continue;
        }
        let (start, end) = (tail.max(0.0), head.min(length));
        let dir = span.normalize_or(Vec3::NEG_Z);
        transform.translation = tracer.from + dir * f32::midpoint(start, end);
        transform.rotation = Quat::from_rotation_arc(Vec3::Y, dir);
        transform.scale = Vec3::new(tracer.radius, end - start, tracer.radius);
    }
}

fn light_gate(
    hub: Res<Hub>,
    time: Res<Time>,
    settings: Res<Settings>,
    gate: Single<&MeshMaterial3d<StandardMaterial>, With<Gate>>,
    mut level: Local<f32>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let waiting = if settings.reduced_motion {
        0.12
    } else {
        0.12 + 0.1 * (time.elapsed_secs() * std::f32::consts::PI).sin()
    };
    let goal = if hub.online() { 1.0 } else { waiting };
    let next = *level + (goal - *level) * (1.0 - (-4.0 * time.delta_secs()).exp());
    if (next - *level).abs() > 1e-4
        && let Some(mut material) = materials.get_mut(&gate.0)
    {
        material.emissive = LinearRgba::rgb(3600.0, 1500.0, 380.0) * next;
    }
    *level = next;
}

/// Connected trackers float at the front, right of the menus, and sink when play starts.
fn show_beacons(
    mut commands: Commands,
    kit: Res<Kit>,
    hub: Res<Hub>,
    screen: Res<State<Screen>>,
    time: Res<Time>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut beacons: Query<(Entity, &Beacon, &mut Transform)>,
) {
    const HIDDEN_Y: f32 = -0.9;
    let shown = matches!(screen.get(), Screen::Title | Screen::Connection);
    let spacing = (0.6 / hub.trackers.len().max(1) as f32).min(0.24);
    let place = |index: usize| {
        let x = 0.42 + (index as f32 - (hub.trackers.len() as f32 - 1.0) / 2.0) * spacing;
        Vec3::new(x, if shown { -0.12 } else { HIDDEN_Y }, -0.5)
    };
    for (entity, beacon, mut transform) in &mut beacons {
        let index = hub
            .trackers
            .iter()
            .position(|t| Shooter::Tracker(t.uuid) == beacon.0);
        let Some(index) = index.filter(|_| shown || transform.translation.y > HIDDEN_Y + 0.05)
        else {
            commands.entity(entity).despawn();
            continue;
        };
        let ease = 1.0 - (-5.0 * time.delta_secs()).exp();
        transform.translation = transform.translation.lerp(place(index), ease);
        transform.rotation = transform
            .rotation
            .slerp(hub.trackers[index].rotation(), ease);
    }
    if !shown {
        return;
    }
    for (index, tracker) in hub.trackers.iter().enumerate() {
        let shooter = Shooter::Tracker(tracker.uuid);
        if beacons.iter().any(|(_, beacon, _)| beacon.0 == shooter) {
            continue;
        }
        let color = hub.color(shooter);
        let mut material = |material| materials.add(material);
        let body = material(paint(color, 0.35, 0.0));
        let dark = material(paint(Color::srgb(0.06, 0.06, 0.07), 0.2, 0.0));
        let light = material(StandardMaterial {
            emissive: color.to_linear() * 2500.0,
            ..paint(color, 0.4, 0.0)
        });
        commands
            .spawn((
                Beacon(shooter),
                Transform::from_translation(place(index).with_y(HIDDEN_Y)),
                Visibility::default(),
            ))
            .with_children(|unit| {
                let mut part =
                    |mesh: &Handle<Mesh>, material: Handle<StandardMaterial>, at, size| {
                        unit.spawn((
                            Mesh3d(mesh.clone()),
                            RaytracingMesh3d(mesh.clone()),
                            MeshMaterial3d(material),
                            Transform::from_translation(at).with_scale(size),
                        ));
                    };
                // The lens is at -Z, where the tracker looks.
                part(&kit.block, body, Vec3::ZERO, Vec3::new(0.055, 0.05, 0.11));
                part(
                    &kit.ball,
                    dark,
                    Vec3::NEG_Z * 0.055,
                    Vec3::new(0.021, 0.021, 0.012),
                );
                part(
                    &kit.block,
                    light,
                    Vec3::new(0.0, 0.026, 0.025),
                    Vec3::new(0.02, 0.004, 0.04),
                );
            });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use bevy::ecs::component::ComponentId;
    use bevy::ecs::system::RunSystemOnce as _;

    use super::*;

    #[test]
    fn nothing_of_a_room_stays_on_the_camera() {
        let parts = |world: &World, camera: Entity| -> BTreeSet<ComponentId> {
            let camera = world.entity(camera);
            camera.archetype().components().iter().copied().collect()
        };
        let mut world = World::new();
        world.insert_resource(ambient());
        let camera = world.spawn(Camera3d::default()).id();
        let before = parts(&world, camera);

        let mut commands = world.commands();
        let mut frame = Frame::default();
        enter_room(&mut commands.entity(camera), &mut frame, 1);
        assert!(frame.wipe <= 0.0);
        world.flush();
        world.entity_mut(camera).insert((
            Skybox::default(),
            GeneratedEnvironmentMapLight::default(),
            EnvironmentMapLight::default(),
            DistanceFog::default(),
            SpatialListener::new(1.0),
        ));
        world.resource_mut::<GlobalAmbientLight>().brightness = 0.0;
        let mut view = world.get_mut::<Camera>(camera).unwrap();
        view.clear_color = ClearColorConfig::Custom(Color::BLACK);
        assert_ne!(parts(&world, camera), before);

        world.run_system_once(leave_room).unwrap();
        assert_eq!(parts(&world, camera), before);
        let brightness = world.resource::<GlobalAmbientLight>().brightness;
        assert!((brightness - ambient().brightness).abs() < 1e-6);
        let view = world.get::<Camera>(camera).unwrap();
        assert!(matches!(view.clear_color, ClearColorConfig::Default));
    }

    #[test]
    fn a_tracer_joins_the_scored_line_at_the_glass_without_a_kink() {
        let (glass, next) = (Vec3::new(0.2, 0.1, 0.0), Vec3::new(0.5, -0.1, -3.0));
        for muzzle in [Vec3::new(-1.1, -0.1, 2.0), Vec3::new(1.4, 0.3, 1.0)] {
            let points = approach(muzzle, glass, next);
            assert_eq!((points[0], points[points.len() - 1]), (muzzle, glass));
            let line = (next - glass).normalize();
            let turns = points.windows(2).map(|leg| (leg[1] - leg[0]).normalize());
            let turns: Vec<Vec3> = turns.chain([line]).collect();
            for pair in turns.windows(2) {
                assert!(pair[0].dot(pair[1]) > 0.97, "{muzzle}: {pair:?}");
            }
        }
    }
}
