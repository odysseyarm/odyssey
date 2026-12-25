//! An indoor and an outdoor shooting range, with scoring paper and steel targets that stand up.
//! With true size on, the scene is drawn at its real size as seen through the screen, so a target
//! at 7 yards looks like a real one at 7 yards.

mod paint;
mod rules;
mod world;

use std::collections::HashMap;

use bevy::anti_alias::smaa::Smaa;
use bevy::camera::visibility::RenderLayers;
use bevy::light::{EnvironmentMapLight, NotShadowCaster, Skybox};
use bevy::pbr::ScreenSpaceAmbientOcclusion;
use bevy::picking::mesh_picking::ray_cast::{
    MeshRayCast, MeshRayCastSettings, RayCastVisibility, RayMeshHit,
};
use bevy::prelude::*;
use bevy::ui::UiGlobalTransform;
pub(crate) use rules::{Command, Place, Range, Targets};
use rules::{Mark, Steel, SteelRange, group, mark};
use world::{Built, Hinge, LAYER, Lane, Lit, Look, Only, Plate, Sheet, Solid};

use crate::game::{Action, Screen};
use crate::hub::{Link, Request, Uuid};
use crate::players::{Hub, Mouse, Shooter, Shot, Tracker, aims};
use crate::scene::{self, Kit};
use crate::settings::{Setting, Settings};
use crate::sound::Sound;
use crate::trace::Frame;
use crate::ui::{Choice, Popup, Press};
use crate::window::{Eye, glass_point};

/// Length of a shot that hits nothing, in meters.
const FAR: f32 = 120.0;
/// Seconds to aim at the center after choosing Zero.
const ZERO_DELAY: f32 = 3.0;
/// Position of a flashlight from the eye, in meters.
const FLASHLIGHT_AT: Vec3 = Vec3::new(0.1, -0.15, -0.2);
const FLASHLIGHT_LUMENS: f32 = 480_000.0;
/// Up to here a flashlight has its normal brightness. Beyond, it grows with the distance, so that
/// the backstop stays visible.
const FLASHLIGHT_FULL: f32 = 3.0;

/// The range that is built, and its light.
#[derive(Resource, PartialEq, Clone, Copy)]
struct Shown {
    place: Place,
    night: bool,
}

/// Hits on the paper since the holes were cleared, from its center.
#[derive(Resource, Default)]
pub(crate) struct Hits(HashMap<Shooter, Vec<Vec2>>);

impl Hits {
    pub(crate) fn text(&self, shooter: Shooter) -> String {
        let Some(hits) = self.0.get(&shooter) else {
            return String::new();
        };
        let count = hits.len();
        let hits_text = format!("{count} hit{}", if count == 1 { "" } else { "s" });
        group(hits).map_or(hits_text.clone(), |inches| {
            format!("{hits_text}, {inches:.1} in group")
        })
    }
}

/// The tracker that is about to be zeroed, and the seconds left to aim.
#[derive(Resource, Default)]
pub(crate) struct Zeroing(pub(crate) Option<(Uuid, f32)>);

#[derive(Component)]
struct Hole;

#[derive(Component)]
struct Flashlight(Shooter);

pub(crate) struct RangePlugin;

impl Plugin for RangePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Range>()
            .init_resource::<Hits>()
            .init_resource::<Zeroing>()
            .insert_resource(SteelRange::new(1, 0))
            .add_systems(OnEnter(Screen::Range), enter)
            .add_systems(OnExit(Screen::Range), leave)
            .add_systems(
                Update,
                (
                    (keys, control).chain(),
                    build,
                    relight,
                    (zero, move_paper, raise_steel),
                    shoot,
                    shine,
                )
                    .chain()
                    .run_if(in_state(Screen::Range)),
            );
    }
}

fn enter(
    mut commands: Commands,
    camera: Single<Entity, With<Camera3d>>,
    mut frame: ResMut<Frame>,
    mut hits: ResMut<Hits>,
) {
    // The ray tracer knows only the lagoon.
    frame.wipe = 0.0;
    hits.0.clear();
    commands.entity(*camera).insert((
        RenderLayers::layer(LAYER),
        ScreenSpaceAmbientOcclusion::default(),
        Smaa::default(),
    ));
}

fn leave(
    mut commands: Commands,
    camera: Single<Entity, With<Camera3d>>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut zeroing: ResMut<Zeroing>,
) {
    commands.remove_resource::<Shown>();
    commands.remove_resource::<Look>();
    commands.entity(*camera).remove::<(
        RenderLayers,
        ScreenSpaceAmbientOcclusion,
        bevy::core_pipeline::prepass::DepthPrepass,
        bevy::core_pipeline::prepass::NormalPrepass,
        Smaa,
        Skybox,
        GeneratedEnvironmentMapLight,
        EnvironmentMapLight,
        DistanceFog,
    )>();
    *ambient = scene::ambient();
    zeroing.0 = None;
}

/// Every control has a key too.
fn keys(
    keys: Res<ButtonInput<KeyCode>>,
    range: Res<Range>,
    hub: Res<Hub>,
    mut presses: MessageWriter<Press>,
    mut shots: MessageWriter<Shot>,
) {
    let other_place = match range.place {
        Place::Indoor => Place::Outdoor,
        Place::Outdoor => Place::Indoor,
    };
    let other_targets = match range.targets {
        Targets::Paper => Targets::Steel,
        Targets::Steel => Targets::Paper,
    };
    for (key, command) in [
        (KeyCode::F1, Command::Controls),
        (KeyCode::F2, Command::Clear),
        (KeyCode::F3, Command::Crosshairs),
        (KeyCode::F4, Command::ZeroTarget),
        (KeyCode::F5, Command::Place(other_place)),
        (KeyCode::F6, Command::Night(!range.night)),
        (KeyCode::KeyT, Command::TrueSize),
        (KeyCode::KeyX, Command::Targets(other_targets)),
        (KeyCode::KeyR, Command::MatchDistance),
        (KeyCode::Digit1, Command::Yards(Range::YARDS[0])),
        (KeyCode::Digit2, Command::Yards(Range::YARDS[1])),
        (KeyCode::Digit3, Command::Yards(Range::YARDS[2])),
    ] {
        if keys.just_pressed(key) {
            presses.write(Press(Action::Range(command)));
        }
    }
    if keys.just_pressed(KeyCode::Period) {
        let tracker = hub.trackers.iter().find_map(|t| Some((t.uuid, t.aim()?)));
        let (shooter, aim) = tracker.map_or((Shooter::Mouse, Vec2::splat(0.5)), |(uuid, aim)| {
            (Shooter::Tracker(uuid), aim)
        });
        shots.write(Shot {
            shooter,
            aim,
            from: None,
        });
    }
}

fn control(
    mut presses: MessageReader<Press>,
    mut commands: Commands,
    mut range: ResMut<Range>,
    mut settings: ResMut<Settings>,
    mut hits: ResMut<Hits>,
    mut zeroing: ResMut<Zeroing>,
    hub: Res<Hub>,
    link: Option<Res<Link>>,
    holes: Query<Entity, With<Hole>>,
) {
    for Press(action) in presses.read() {
        let Action::Range(command) = *action else {
            continue;
        };
        let mut clear = matches!(command, Command::Clear);
        match command {
            Command::Place(place) => {
                clear |= range.place != place;
                range.place = place;
            }
            Command::Targets(targets) => {
                clear |= range.targets != targets;
                range.targets = targets;
            }
            Command::Night(night) => range.night = night,
            Command::Yards(yards) => range.yards = yards,
            Command::MatchDistance => {
                range.matched_from = match range.matched_from {
                    None => hub.standing().filter(|_| !range.true_size),
                    Some(_) => None,
                };
            }
            Command::TrueSize => range.true_size = !range.true_size,
            Command::ZeroTarget => range.zero_target = !range.zero_target,
            Command::Controls => range.controls = !range.controls,
            Command::Crosshairs => {
                let shown = settings.crosshairs;
                if let Some(changed) = settings.stepped(Setting::Crosshairs, !shown) {
                    changed.save();
                    *settings = changed;
                }
            }
            Command::Zero(uuid) => zeroing.0 = Some((uuid, ZERO_DELAY)),
            Command::ResetZero(uuid) => {
                zeroing.0 = None;
                if let Some(link) = &link {
                    link.request(Request::ResetZero(uuid));
                }
            }
            Command::Clear => {}
        }
        if clear {
            hits.0.clear();
            for hole in &holes {
                commands.entity(hole).despawn();
            }
        }
    }
}

fn build(
    mut commands: Commands,
    range: Res<Range>,
    shown: Option<Res<Shown>>,
    time: Res<Time<Real>>,
    built: Query<Entity, (With<Built>, Without<ChildOf>)>,
    mut steel: ResMut<SteelRange>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    if shown.is_some_and(|shown| shown.place == range.place) {
        return;
    }
    for entity in &built {
        commands.entity(entity).despawn();
    }
    let stands = world::steel_spots(range.place).len();
    *steel = SteelRange::new(time.elapsed().subsec_nanos(), stands);
    world::build(
        range.place,
        &mut commands,
        &mut meshes,
        &mut materials,
        &mut images,
    );
    commands.remove_resource::<Shown>();
}

fn relight(
    mut commands: Commands,
    range: Res<Range>,
    look: Option<Res<Look>>,
    shown: Option<Res<Shown>>,
    camera: Single<Entity, With<Camera3d>>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut lights: Query<(&Lit, Option<&mut DirectionalLight>, Option<&mut SpotLight>)>,
) {
    let wanted = Shown {
        place: range.place,
        night: range.night,
    };
    let Some(look) = look.filter(|_| shown.is_none_or(|shown| *shown != wanted)) else {
        return;
    };
    world::light(
        range.night,
        range.place,
        &look,
        &mut commands,
        *camera,
        &mut ambient,
        &mut materials,
        &mut lights,
    );
    commands.insert_resource(wanted);
}

fn zero(time: Res<Time>, hub: Res<Hub>, link: Option<Res<Link>>, mut zeroing: ResMut<Zeroing>) {
    let Some((uuid, left)) = &mut zeroing.0 else {
        return;
    };
    *left -= time.delta_secs();
    if *left > 0.0 {
        return;
    }
    // The hub solves the zero from this report, because by the time the request arrives the
    // tracker may be aimed at another screen.
    let tracker = hub.trackers.iter().find(|tracker| tracker.uuid == *uuid);
    if let Some((link, aimed)) = link.zip(tracker.and_then(Tracker::aimed)) {
        link.request(Request::Zero(*uuid, aimed));
    }
    zeroing.0 = None;
}

/// Keeps the paper at the chosen distance from the eye.
fn move_paper(
    range: Res<Range>,
    hub: Res<Hub>,
    eye: Res<Eye>,
    time: Res<Time>,
    mut lane: Query<(&mut Transform, Ref<Lane>)>,
    mut kinds: Query<(&Only, &mut Visibility)>,
) {
    for (Only(targets), mut visibility) in &mut kinds {
        let wanted = if *targets == range.targets {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        visibility.set_if_neq(wanted);
    }
    for (mut paper, lane) in &mut lane {
        let goal = eye.in_scene().z - range.paper_distance(hub.standing());
        let ease = if lane.is_added() {
            1.0
        } else {
            1.0 - (-6.0 * time.delta_secs()).exp()
        };
        paper.translation.z += (goal - paper.translation.z) * ease;
    }
}

fn raise_steel(
    range: Res<Range>,
    look: Option<Res<Look>>,
    time: Res<Time>,
    settings: Res<Settings>,
    mut steel: ResMut<SteelRange>,
    mut hinges: Query<(&mut Hinge, &mut Transform)>,
    mut plates: Query<(&Plate, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let Some(look) = look else { return };
    if range.targets == Targets::Steel {
        steel.advance(time.delta_secs());
    } else {
        steel.stands.fill(Steel::Down);
    }
    for (mut hinge, mut transform) in &mut hinges {
        let stands = steel.stands.get(hinge.stand);
        let up = stands.is_some_and(|stand| *stand != Steel::Down);
        let step = if settings.reduced_motion {
            1.0
        } else {
            time.delta_secs() / if up { 0.35 } else { 0.45 }
        };
        hinge.up = (hinge.up + if up { step } else { -step }).clamp(0.0, 1.0);
        // It speeds up as it falls, and slows down as it stands.
        let lean = (1.0 - hinge.up).powi(2) * -1.5;
        transform.rotation = Quat::from_rotation_x(lean);
    }
    for (plate, mut skin) in &mut plates {
        let up = hinges
            .iter()
            .find(|(hinge, _)| hinge.stand == plate.0)
            .map_or(0.0, |(hinge, _)| hinge.up);
        let wanted = match steel.stands.get(plate.0) {
            Some(Steel::Enemy) => &look.enemy,
            Some(Steel::Friendly(_)) => &look.friendly,
            // It keeps its color while it falls.
            _ if up > 0.05 => continue,
            _ => &look.steel,
        };
        if skin.0 != *wanted {
            skin.0 = wanted.clone();
        }
    }
}

/// Casts a ray from the eye through `aim`. Returns the points on the glass and at the end of the
/// ray, in meters, and the hit.
fn look_at(
    rays: &mut MeshRayCast,
    eye: &Eye,
    aim: Vec2,
    aspect: f32,
    solid: &impl Fn(Entity) -> bool,
) -> (Vec3, Vec3, Option<(Entity, RayMeshHit)>) {
    let glass = glass_point(aim, aspect) * eye.unit;
    let from = eye.in_scene();
    let Ok(dir) = Dir3::new(glass - from) else {
        return (glass, glass, None);
    };
    let settings = MeshRayCastSettings::default()
        .with_visibility(RayCastVisibility::Visible)
        .with_filter(solid);
    let hit = rays.cast_ray(Ray3d::new(from, dir), &settings).first();
    let end = hit.map_or(from + dir * FAR, |(_, hit)| hit.point);
    (glass, end, hit.cloned())
}

fn shoot(
    mut commands: Commands,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut rays: MeshRayCast,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut steel: ResMut<SteelRange>,
    mut hits: ResMut<Hits>,
    kit: Res<Kit>,
    look: Option<Res<Look>>,
    eye: Res<Eye>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    window: Single<&Window>,
    buttons: Query<(&ComputedNode, &UiGlobalTransform), With<Choice>>,
    solids: Query<(Option<&Plate>, Has<Sheet>, Option<&ChildOf>), With<Solid>>,
    places: Query<&GlobalTransform>,
) {
    let Some(look) = look else {
        shots.clear();
        return;
    };
    let size = window.physical_size().as_vec2();
    let aspect = size.x / size.y.max(1.0);
    for shot in shots.read() {
        let on_button = buttons
            .iter()
            .any(|(node, at)| node.contains_point(*at, shot.aim * size));
        if on_button || (shot.shooter == Shooter::Mouse && !hub.mouse_plays(&settings)) {
            continue;
        }
        let standing = |plate: Option<&Plate>| {
            plate.is_none_or(|plate| {
                steel.stands.get(plate.0).copied().unwrap_or(Steel::Down) != Steel::Down
            })
        };
        let solid = |entity: Entity| solids.get(entity).is_ok_and(|(plate, ..)| standing(plate));
        let (glass, end, hit) = look_at(&mut rays, &eye, shot.aim, aspect, &solid);
        let color = hub.color(shot.shooter);
        // Short legs near the glass, where the tracer looks thick, and long ones far away.
        let path: Vec<Vec3> = [0.0, 0.03, 0.08, 0.2, 0.45, 1.0]
            .map(|part| glass.lerp(end, part))
            .to_vec();
        scene::spawn_tracer(
            &mut commands,
            &kit,
            &mut materials,
            scene::Flight {
                from: shot.from.map(|from| from * eye.unit),
                eye: eye.in_scene(),
                color,
                range: Some((eye.unit, LAYER)),
            },
            &path,
        );
        sounds.write(Sound::Shot);
        let Some((entity, hit)) = hit else { continue };
        let Ok((plate, sheet, parent)) = solids.get(entity) else {
            continue;
        };
        // A hole belongs to the target, so that it moves with it.
        let parent = parent.map(ChildOf::parent);
        let base = parent
            .and_then(|parent| places.get(parent).ok())
            .copied()
            .unwrap_or_default();
        let away = hit.point.distance(eye.in_scene());
        let world = Transform::from_translation(hit.point + hit.normal * 0.004)
            .with_rotation(Quat::from_rotation_arc(Vec3::Z, hit.normal))
            .with_scale(Vec3::splat((away * 0.0024).max(0.014)));
        let hole = commands
            .spawn((
                Hole,
                Built,
                DespawnOnExit(Screen::Range),
                RenderLayers::layer(LAYER),
                NotShadowCaster,
                Mesh3d(look.quad.clone()),
                MeshMaterial3d(materials.add(StandardMaterial {
                    base_color: color,
                    base_color_texture: Some(look.hole.clone()),
                    perceptual_roughness: 0.9,
                    alpha_mode: AlphaMode::Blend,
                    depth_bias: 20.0,
                    ..default()
                })),
                GlobalTransform::from(world).reparented_to(&base),
            ))
            .id();
        if let Some(parent) = parent {
            commands.entity(parent).add_child(hole);
        }
        let mut say = |text: &str| {
            commands.spawn(Popup::note(shot.aim, text.into(), color));
        };
        if sheet {
            let at = base.affine().inverse().transform_point3(hit.point);
            hits.0.entry(shot.shooter).or_default().push(at.truncate());
            match mark(at.truncate()) {
                Mark::X => say("X"),
                Mark::Ring(points) => say(&points.to_string()),
                Mark::Figure => say("Hit"),
                Mark::Paper => {}
            }
            sounds.write(Sound::Tick);
        }
        if let Some(plate) = plate {
            say(match steel.hit(plate.0) {
                Steel::Friendly(_) => "Friendly",
                _ => "Hit",
            });
            sounds.write(Sound::Hit);
        }
    }
}

/// At night everyone who aims has a flashlight.
fn shine(
    mut commands: Commands,
    mut rays: MeshRayCast,
    range: Res<Range>,
    eye: Res<Eye>,
    hub: Res<Hub>,
    mouse: Res<Mouse>,
    settings: Res<Settings>,
    window: Single<&Window>,
    solids: Query<(), With<Solid>>,
    mut lights: Query<(Entity, &Flashlight, &mut Transform, &mut SpotLight)>,
) {
    let mut lit = Vec::new();
    if range.night {
        lit = aims(&hub, &mouse, hub.mouse_plays(&settings));
        lit.retain(|(shooter, _)| *shooter != Shooter::Mouse || hub.mouse_plays(&settings));
    }
    let aspect = window.width() / window.height().max(1.0);
    let from = eye.in_scene() + FLASHLIGHT_AT;
    let mut beam = |aim: Vec2| {
        let solid = |entity: Entity| solids.contains(entity);
        let (_, end, _) = look_at(&mut rays, &eye, aim, aspect, &solid);
        let at = Transform::from_translation(from).looking_at(end, Vec3::Y);
        let far = (from.distance(end) / FLASHLIGHT_FULL).max(1.0);
        (at, FLASHLIGHT_LUMENS * far)
    };
    for (entity, flashlight, mut at, mut light) in &mut lights {
        let index = lit.iter().position(|(shooter, _)| *shooter == flashlight.0);
        let Some(index) = index else {
            commands.entity(entity).despawn();
            continue;
        };
        (*at, light.intensity) = beam(lit.swap_remove(index).1);
    }
    for (shooter, aim) in lit {
        let (at, intensity) = beam(aim);
        commands.spawn((
            Flashlight(shooter),
            DespawnOnExit(Screen::Range),
            RenderLayers::layer(LAYER),
            SpotLight {
                intensity,
                color: Color::srgb(0.95, 0.97, 1.0),
                range: 90.0,
                inner_angle: 0.07,
                outer_angle: 0.21,
                shadow_maps_enabled: true,
                ..default()
            },
            at,
        ));
    }
}

#[cfg(test)]
mod tests {
    use bevy::camera::visibility::VisibilityPlugin;
    use bevy::ecs::system::RunSystemOnce as _;
    use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

    use super::*;

    #[test]
    fn a_shot_reaches_the_paper_from_wherever_the_player_stands() {
        for place in [Place::Indoor, Place::Outdoor] {
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                AssetPlugin::default(),
                TransformPlugin,
                VisibilityPlugin,
            ))
            .init_asset::<Mesh>()
            .init_asset::<SkinnedMeshInverseBindposes>()
            .init_asset::<StandardMaterial>()
            .init_asset::<Image>();
            let build = move |mut commands: Commands,
                              mut meshes: ResMut<Assets<Mesh>>,
                              mut materials: ResMut<Assets<StandardMaterial>>,
                              mut images: ResMut<Assets<Image>>| {
                world::build(
                    place,
                    &mut commands,
                    &mut meshes,
                    &mut materials,
                    &mut images,
                );
            };
            app.world_mut().run_system_once(build).unwrap();
            app.update();
            let look = move |mut rays: MeshRayCast,
                             solids: Query<(), With<Solid>>,
                             sheets: Query<(), With<Sheet>>| {
                for meters in [0.5_f32, 2.0, 4.0, 5.0, 6.0, 10.0, 15.0] {
                    let eye = Eye::at(Vec3::Z * meters, 1.0);
                    let solid = |entity: Entity| solids.contains(entity);
                    let (.., hit) = look_at(&mut rays, &eye, Vec2::splat(0.5), 16.0 / 9.0, &solid);
                    let paper = hit.is_some_and(|(entity, _)| sheets.contains(entity));
                    assert!(paper, "{place:?} from {meters} m");
                }
            };
            app.world_mut().run_system_once(look).unwrap();
        }
    }
}
