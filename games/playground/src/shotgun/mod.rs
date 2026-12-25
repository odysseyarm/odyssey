//! A shotgun game on an open field. Every pellet flies on its own to a paper target at a real
//! distance or to a flying clay, and the screen shows where they arrived.

mod clays;
mod diagram;
mod roster;
mod rules;
mod stand;

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
pub(crate) use clays::{CLAYS, Clays};
pub(crate) use roster::Roster;
pub(crate) use rules::{Load, Phase, Round, STAGES};

use self::rules::{Event, Pattern, TARGET};
use crate::game::Screen;
use crate::players::{Hub, Shooter, Shot};
use crate::range::{FLOOR, Grounds, INCH, LAYER, Lit, Place, YARD, build_grounds, light};
use crate::scene::{self, Kit};
use crate::settings::Settings;
use crate::sound::Sound;
use crate::theme::Fonts;
use crate::trace::Frame;
use crate::ui::{self, Popup};
use crate::window::{Eye, glass_point, screen_point};

/// The view without a calibrated screen or a tracker, in world units. It stands 3 m back from the
/// screen, farther than in the range, so that far targets are not too small to see.
pub(crate) const EYE: Vec3 = Vec3::new(0.0, 0.08, 4.0);
/// Width and height of the paper, which is large enough for a birdshot pattern at 50 yards.
const BOARD: f32 = 1.8;
/// Most tracers drawn for one shell.
const TRACERS: usize = 9;

#[derive(Resource)]
struct Props {
    disc: Handle<Mesh>,
    ring: Handle<StandardMaterial>,
}

#[derive(Component)]
struct Board;

/// A pellet hole, of the player who shot it.
#[derive(Component)]
struct Hole(Shooter);

/// A player's number at the middle of their pattern, in meters on the board.
#[derive(Component)]
struct Mark(Shooter, Vec2);

pub(crate) struct ShotgunPlugin;

impl Plugin for ShotgunPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(stand::StandPlugin)
            .add_systems(
                OnEnter(Screen::Shotgun),
                (enter, build_board.run_if(resource_exists::<Round>)),
            )
            .add_systems(OnExit(Screen::Shotgun), leave)
            .add_systems(
                Update,
                (play, stand_board, place_marks)
                    .chain()
                    .run_if(in_state(Screen::Shotgun).and_then(resource_exists::<Round>)),
            );
    }
}

fn enter(
    mut commands: Commands,
    camera: Single<Entity, With<Camera3d>>,
    mut frame: ResMut<Frame>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut lights: Query<(&Lit, Option<&mut DirectionalLight>, Option<&mut SpotLight>)>,
    mut shots: ResMut<Messages<Shot>>,
) {
    // The shot that chose the game in the menu.
    shots.clear();
    // The ray tracer knows only the lagoon.
    frame.wipe = 0.0;
    scene::enter_room(&mut commands.entity(*camera), LAYER);
    let look = build_grounds(
        Grounds::Field,
        &mut commands,
        &mut meshes,
        &mut materials,
        &mut images,
    );
    light(
        false,
        Place::Outdoor,
        &look,
        &mut commands,
        *camera,
        &mut ambient,
        &mut materials,
        &mut lights,
    );
}

fn build_board(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let matte = |color: Color| StandardMaterial {
        base_color: color,
        perceptual_roughness: 0.9,
        ..default()
    };
    let paper = materials.add(matte(Color::srgb(0.74, 0.65, 0.48)));
    let ink = materials.add(matte(Color::srgb(0.05, 0.05, 0.05)));
    let timber = materials.add(matte(Color::srgb(0.44, 0.33, 0.22)));
    let block = meshes.add(Cuboid::from_length(1.0));
    let circle = meshes.add(Annulus::new(TARGET - 0.5 * INCH, TARGET + 0.5 * INCH));
    let leg = -BOARD / 2.0 - FLOOR;
    commands
        .spawn((
            Board,
            DespawnOnExit(Screen::Shotgun),
            Transform::from_xyz(0.0, 0.0, -10.0),
            Visibility::default(),
        ))
        .with_children(|board| {
            let mut part = |mesh: &Handle<Mesh>, skin: &Handle<StandardMaterial>, at| {
                board.spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(skin.clone()),
                    at,
                    RenderLayers::layer(LAYER),
                ));
            };
            let boxed =
                |x: f32, y: f32, z: f32, size: Vec3| Transform::from_xyz(x, y, z).with_scale(size);
            part(
                &block,
                &paper,
                boxed(0.0, 0.0, -0.01, Vec3::new(BOARD, BOARD, 0.01)),
            );
            part(&circle, &ink, Transform::from_xyz(0.0, 0.0, 0.001));
            for size in [Vec3::new(0.16, 0.02, 0.001), Vec3::new(0.02, 0.16, 0.001)] {
                part(&block, &ink, boxed(0.0, 0.0, 0.0, size));
            }
            for x in [-0.8, 0.8] {
                let y = -BOARD / 2.0 - leg / 2.0 + 0.05;
                part(
                    &block,
                    &timber,
                    boxed(x, y, -0.04, Vec3::new(0.07, leg + 0.1, 0.07)),
                );
            }
        });
    commands.insert_resource(Props {
        disc: meshes.add(Circle::new(1.0)),
        ring: materials.add(StandardMaterial {
            unlit: true,
            ..matte(Color::BLACK)
        }),
    });
}

fn leave(
    mut commands: Commands,
    camera: Single<Entity, With<Camera3d>>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    scene::leave_room(&mut commands.entity(*camera));
    *ambient = scene::ambient();
}

fn play(
    mut commands: Commands,
    mut round: ResMut<Round>,
    time: Res<Time>,
    eye: Res<Eye>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    window: Single<&Window>,
    // Grouped, because a system takes at most 16 parameters.
    (fonts, kit, props): (Res<Fonts>, Res<Kit>, Res<Props>),
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    board: Single<Entity, With<Board>>,
    drawn: Query<(Entity, Option<&Hole>, Option<&Mark>), Or<(With<Hole>, With<Mark>)>>,
    panels: Query<Entity, With<diagram::Panel>>,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut next: ResMut<NextState<Screen>>,
) {
    let present = hub.present(&settings);
    match round.advance(time.delta_secs(), &present) {
        Some(Event::Next) => {
            sounds.write(Sound::Start);
            for (entity, ..) in &drawn {
                commands.entity(entity).despawn();
            }
            for panel in &panels {
                commands.entity(panel).despawn();
            }
        }
        Some(Event::Finished) => {
            sounds.write(Sound::Finish);
            next.set(Screen::Results);
        }
        None => {}
    }
    let aspect = window.width() / window.height().max(1.0);
    // Only the last shell of a frame has its drawings on screen.
    let mut last = None;
    for shot in shots.read() {
        if shot.shooter == Shooter::Mouse && !hub.mouse_plays(&settings) {
            continue;
        }
        let color = hub.color(shot.shooter);
        let from = eye.in_scene();
        let dir = glass_point(shot.aim, aspect) * eye.unit - from;
        let Some(pattern) = round.shoot(shot.shooter, from, dir) else {
            sounds.write(Sound::Tick);
            let why = if round.phase == Phase::Open {
                "No shells left"
            } else {
                "Wait for the target"
            };
            commands.spawn(Popup::note(shot.aim, why.into(), color));
            continue;
        };
        sounds.write(Sound::Shot);
        if pattern.on_target > 0 {
            sounds.write(Sound::Hit);
        }
        commands.spawn(Popup::note(
            shot.aim,
            format!("+{}", pattern.on_target),
            color,
        ));
        let flight = scene::Flight {
            from: shot.from.map(|from| from * eye.unit),
            eye: from,
            color,
            range: Some((eye.unit, LAYER)),
        };
        let kept = pattern.paths.len().div_ceil(TRACERS);
        let tracers: Vec<_> = pattern.paths.iter().step_by(kept).collect();
        let tracers: Vec<_> = tracers
            .into_iter()
            .filter_map(|p| beyond_glass(p))
            .collect();
        scene::spawn_tracers(&mut commands, &kit, &mut materials, flight, &tracers);

        for (entity, hole, mark) in &drawn {
            let owner = hole.map(|hole| hole.0).or(mark.map(|mark| mark.0));
            if owner == Some(shot.shooter) {
                commands.entity(entity).despawn();
            }
        }
        spawn_holes(&mut commands, &props, &mut materials, *board, &pattern, {
            let color = StandardMaterial {
                base_color: color,
                unlit: true,
                ..default()
            };
            (color, round.load)
        });
        if let Some((number, center)) = round.roster.number(shot.shooter).zip(pattern.center()) {
            commands.spawn((
                Mark(shot.shooter, center),
                DespawnOnExit(Screen::Shotgun),
                ui::mark(Vec2::splat(-1.0), Some(number), color),
            ));
        }
        last = Some(pattern);
    }
    if let Some(pattern) = last {
        for panel in &panels {
            commands.entity(panel).despawn();
        }
        diagram::show(
            &mut commands,
            &mut images,
            &fonts,
            round.load,
            &pattern,
            hub.name(pattern.by),
            hub.color(pattern.by),
        );
    }
}

/// The part of a pellet's path from where it passes the glass, as a tracer needs it. `None` if the
/// pellet met the ground before that, or right behind it.
fn beyond_glass(path: &[Vec3]) -> Option<Vec<Vec3>> {
    let (from, next) = (path[0], *path.get(1)?);
    let glass = from.lerp(next, from.z / (from.z - next.z));
    let rest = path[1..].iter().copied().filter(|at| at.z < -0.1);
    let tracer: Vec<_> = std::iter::once(glass).chain(rest).collect();
    (tracer.len() > 1).then_some(tracer)
}

fn spawn_holes(
    commands: &mut Commands,
    props: &Props,
    materials: &mut Assets<StandardMaterial>,
    board: Entity,
    pattern: &Pattern,
    (color, load): (StandardMaterial, Load),
) {
    let shell = load.shell();
    // Larger than the pellet, which would be thinner than a pixel.
    let (per_meter, largest) = match load {
        Load::Birdshot => (0.0005, 0.03),
        Load::Buckshot => (0.0016, 0.07),
        Load::Slug => (0.0016, 0.15),
    };
    let distance = f32::from(pattern.yards) * YARD;
    let radius = (distance * per_meter).clamp(shell.diameter / 2.0, largest);
    let color = materials.add(color);
    let on_paper = |at: &&Vec2| at.abs().max_element() < BOARD / 2.0;
    for at in pattern.holes.iter().filter(on_paper) {
        for (skin, size, lift) in [(&props.ring, 1.45, 0.004), (&color, 1.0, 0.006)] {
            commands.spawn((
                Hole(pattern.by),
                Mesh3d(props.disc.clone()),
                MeshMaterial3d(skin.clone()),
                Transform::from_translation(at.extend(lift)).with_scale(Vec3::splat(radius * size)),
                RenderLayers::layer(LAYER),
                ChildOf(board),
            ));
        }
    }
}

/// Keeps the target at its distance from the eye.
fn stand_board(
    round: Res<Round>,
    eye: Res<Eye>,
    time: Res<Time>,
    settings: Res<Settings>,
    board: Single<(&mut Transform, Ref<Board>)>,
) {
    let (mut transform, board) = board.into_inner();
    let goal = eye.in_scene().z - round.distance();
    let ease = if board.is_added() || settings.reduced_motion {
        1.0
    } else {
        1.0 - (-8.0 * time.delta_secs()).exp()
    };
    transform.translation.z += (goal - transform.translation.z) * ease;
}

fn place_marks(
    eye: Res<Eye>,
    window: Single<&Window>,
    board: Single<&Transform, With<Board>>,
    mut marks: Query<(&Mark, &mut Node)>,
) {
    for (Mark(_, at), mut node) in &mut marks {
        let at = at.extend(board.translation.z);
        (node.left, node.top) = on_screen(&eye, &window, at);
    }
}

/// Where a point in the scene shows, from the left and top of the screen.
fn on_screen(eye: &Eye, window: &Window, at: Vec3) -> (Val, Val) {
    let from = eye.in_scene();
    let glass = from + (at - from) * (from.z / (from.z - at.z));
    let aspect = window.width() / window.height().max(1.0);
    let screen = screen_point(glass / eye.unit, aspect);
    (percent(screen.x * 100.0), percent(screen.y * 100.0))
}

#[cfg(test)]
mod tests {
    use super::clays::{Flight, View};
    use super::*;

    #[test]
    fn a_shot_into_the_ground_at_the_glass_has_no_tracer() {
        // A projector screen, and a player who lowers the gun.
        let view = View {
            eye: Vec3::new(0.0, 0.06, 2.6),
            half: Vec2::new(2.0, 1.125),
        };
        let one = Shooter::Mouse;
        for down in [0.5, 0.9, 1.1, 1.4, 2.0, 6.0] {
            let dir = Vec3::new(0.0, -down * view.half.y, 0.0) - view.eye;
            let mut round = Round::new(Load::Birdshot, 1);
            round.advance(2.0, &[one]);
            let pattern = round.shoot(one, view.eye, dir).expect("open");
            let mut clays = Clays::thrown(Flight::Rabbit, &view, 0.5, 1);
            let fired = clays.shoot(one, view.eye, dir, 0.0).expect("in the air");
            for path in pattern.paths.iter().chain(&fired.paths) {
                let tracer = beyond_glass(path);
                assert!(tracer.is_none_or(|tracer| tracer.len() > 1), "{down}");
            }
        }
    }
}
