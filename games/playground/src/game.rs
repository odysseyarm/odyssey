//! The flow between screens, and the shots of a round.

use bevy::prelude::*;
use bevy::window::{Monitor, MonitorSelection, WindowMode};

use crate::dungeon::{Run, Site};
use crate::players::{Hub, Shooter, Shot, Target, View};
use crate::rules::{Event, Mode, Round, Rules};
use crate::scene::{self, Kit, TargetBody};
use crate::settings::{Setting, Settings};
use crate::shotgun::{self, Clays, Load};
use crate::sound::Sound;
use crate::trace::{Frame, Supported};
use crate::ui::{self, Focus, Popup, Press};
use crate::window::{Eye, glass_point, screen_point};
use crate::{Arguments, range};

#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum Screen {
    #[default]
    Title,
    Games,
    Connection,
    Settings,
    Playing,
    Range,
    /// Asks which shells the shotgun game uses.
    Loads,
    Shotgun,
    /// A run through the dungeon or the sewer.
    Dungeon,
    Results,
    /// Asks before quitting, because a stray shot can hit the button.
    Quit,
    /// Asks which screen the game is on. No shot works here, because no aim can be trusted.
    Choose,
}

impl Screen {
    /// Where Escape goes.
    const fn back(self) -> Option<Self> {
        match self {
            Self::Title => None,
            Self::Range | Self::Loads | Self::Shotgun | Self::Dungeon => Some(Self::Games),
            Self::Games
            | Self::Connection
            | Self::Settings
            | Self::Playing
            | Self::Results
            | Self::Quit
            | Self::Choose => Some(Self::Title),
        }
    }

    pub(crate) const fn traits(self) -> Traits {
        let (buttons, plays, lagoon) = match self {
            Self::Title
            | Self::Games
            | Self::Connection
            | Self::Settings
            | Self::Loads
            | Self::Results
            | Self::Quit
            | Self::Choose => (true, false, true),
            Self::Playing => (false, true, true),
            Self::Range => (true, true, false),
            Self::Shotgun | Self::Dungeon => (false, true, false),
        };
        Traits {
            buttons,
            plays,
            lagoon,
        }
    }
}

/// What the other modules need to know about a screen.
pub(crate) struct Traits {
    /// Shots press its buttons.
    pub(crate) buttons: bool,
    /// Players shoot at something other than buttons.
    pub(crate) plays: bool,
    /// The lagoon is behind it, and not a place of its own.
    pub(crate) lagoon: bool,
}

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Open(Screen),
    Play(Mode),
    Explore(Site),
    Shotgun(Load),
    Clays,
    Step(Setting, bool),
    /// Handled in `range`.
    Range(range::Command),
    /// The screen the game is on, by id.
    Choose(u8),
    Quit,
}

pub(crate) struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<Screen>()
            .add_systems(
                Update,
                (
                    leave_with_escape,
                    ask,
                    act,
                    play.run_if(in_state(Screen::Playing)),
                    apply_window_mode.run_if(
                        resource_changed::<Settings>.or_else(any_match_filter::<Added<Monitor>>),
                    ),
                )
                    .chain(),
            )
            .add_systems(Update, forget_focus.run_if(state_changed::<Screen>))
            .add_systems(OnExit(Screen::Playing), clear_targets);
    }
}

fn leave_with_escape(
    keys: Res<ButtonInput<KeyCode>>,
    screen: Res<State<Screen>>,
    mut next: ResMut<NextState<Screen>>,
) {
    if let Some(back) = screen.back().filter(|_| keys.just_pressed(KeyCode::Escape)) {
        next.set(back);
    }
}

/// The focus is the index of a button, and every screen has its own buttons.
fn forget_focus(mut focus: ResMut<Focus>) {
    focus.0 = None;
}

/// Opens the question while the screen is unknown, and closes it once only one is left.
fn ask(hub: Res<Hub>, screen: Res<State<Screen>>, mut next: ResMut<NextState<Screen>>) {
    if hub.target == Target::Ask {
        next.set_if_different(Screen::Choose);
    } else if *screen.get() == Screen::Choose && !hub.several_screens() {
        next.set(Screen::Title);
    }
}

fn act(
    mut presses: MessageReader<Press>,
    mut commands: Commands,
    mut hub: ResMut<Hub>,
    supported: Res<Supported>,
    time: Res<Time<Real>>,
    mut settings: ResMut<Settings>,
    mut arguments: ResMut<Arguments>,
    mut next: ResMut<NextState<Screen>>,
    mut sounds: MessageWriter<Sound>,
    mut exit: MessageWriter<AppExit>,
) {
    let seed = time.elapsed().subsec_nanos();
    for Press(action) in presses.read() {
        info!("{action:?}");
        sounds.write(Sound::Select);
        match *action {
            Action::Open(screen) => next.set(screen),
            Action::Play(mode) => {
                let round = Round::new(mode, seed, rules(&hub, &settings, *supported));
                start(&mut commands, &mut next, Screen::Playing, round);
            }
            Action::Shotgun(load) => {
                let round = shotgun::Round::new(load, seed);
                start(&mut commands, &mut next, Screen::Shotgun, round);
            }
            Action::Clays => start(&mut commands, &mut next, Screen::Shotgun, Clays::new(seed)),
            Action::Explore(site) => {
                let run = Run::new(site, seed, hub.present(&settings).len());
                start(&mut commands, &mut next, Screen::Dungeon, run);
            }
            Action::Step(setting, up) => {
                if let Some(changed) = settings.stepped(setting, up) {
                    changed.save();
                    *settings = changed;
                }
            }
            Action::Range(_) => {}
            Action::Choose(id) => {
                // The player's choice also replaces the screen the game was launched for.
                arguments.screen = None;
                hub.play_on(id);
                settings.screen = Some(id);
                settings.save();
                next.set(Screen::Title);
            }
            Action::Quit => {
                exit.write(AppExit::Success);
            }
        }
    }
}

/// Starts a game in place of the last one, whose results would show instead of its own.
fn start(
    commands: &mut Commands,
    next: &mut NextState<Screen>,
    screen: Screen,
    game: impl Resource,
) {
    commands.remove_resource::<Round>();
    commands.remove_resource::<Run>();
    commands.remove_resource::<shotgun::Round>();
    commands.remove_resource::<Clays>();
    commands.insert_resource(game);
    next.set(screen);
}

fn rules(hub: &Hub, settings: &Settings, supported: Supported) -> Rules {
    Rules {
        reflections: supported.0 && settings.ray_tracing,
        leaning: hub.view(settings) != View::Still,
    }
}

fn play(
    mut commands: Commands,
    round: Option<ResMut<Round>>,
    time: Res<Time>,
    eye: Res<Eye>,
    hub: Res<Hub>,
    settings: Res<Settings>,
    kit: Res<Kit>,
    supported: Res<Supported>,
    window: Single<&Window>,
    mut frame: ResMut<Frame>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut bodies: Query<(Entity, &mut TargetBody)>,
    mut shots: MessageReader<Shot>,
    mut sounds: MessageWriter<Sound>,
    mut next: ResMut<NextState<Screen>>,
) {
    let Some(mut round) = round else { return };
    let count = round.clock.min(0.0).floor();
    round.rules = rules(&hub, &settings, *supported);
    let aspect = window.width() / window.height().max(1.0);
    let mut events = Vec::new();
    if round.mode() == Mode::Steady {
        events = round.seat(hub.present(&settings), aspect, hub.sight());
    }
    for shot in shots.read() {
        if shot.shooter == Shooter::Mouse && !hub.mouse_plays(&settings) {
            continue;
        }
        let color = hub.color(shot.shooter);
        let glass = glass_point(shot.aim, aspect);
        let (path, results) = round.shoot(shot.shooter, eye.position, glass);
        sounds.write(Sound::Shot);
        scene::spawn_tracers(
            &mut commands,
            &kit,
            &mut materials,
            scene::Flight {
                from: shot.from,
                eye: eye.position,
                color,
                range: None,
            },
            &[scene::above_water(&path)],
        );
        for splash in &path.splashes {
            frame.splash(*splash, 0.5);
            sounds.write(Sound::Splash);
        }
        for result in &results {
            match result {
                Event::Hit { points, skips, .. } => {
                    commands.spawn(Popup::bundle(shot.aim, *points, *skips, color));
                }
                Event::Marked { ring, .. } => {
                    commands.spawn(Popup::bundle(shot.aim, *ring, 0, color));
                    commands.spawn((
                        DespawnOnExit(Screen::Playing),
                        ui::mark(shot.aim, round.number(shot.shooter), color),
                    ));
                }
                Event::WrongPlate { by } => {
                    commands.spawn(Popup::note(shot.aim, "Not your plate".into(), color));
                    let plates = round.plates();
                    if let Some(own) = plates.iter().find(|plate| plate.owners.contains(by)) {
                        let at = screen_point(own.center, aspect);
                        commands.spawn(Popup::note(at, "Your plate".into(), color));
                    }
                }
                _ => {}
            }
        }
        events.extend(results);
    }
    // After the shots, because nobody has seen a target that appears now, and `burst` cannot find
    // a body that is still to be spawned.
    events.extend(round.advance(time.delta_secs()));
    if round.clock < 0.0 && round.clock.floor() > count {
        sounds.write(Sound::Tick);
    }
    for event in events {
        match event {
            Event::Started => {
                sounds.write(Sound::Start);
            }
            Event::Appeared(target) => scene::spawn_target(&mut commands, &kit, target),
            Event::Left(target) => scene::release_target(&mut bodies, target.id),
            Event::Hit { target, skips, .. } => {
                scene::burst(&mut commands, &kit, &bodies, target);
                sounds.write(if skips > 0 { Sound::Skip } else { Sound::Hit });
            }
            Event::Marked { .. } => {
                sounds.write(Sound::Hit);
            }
            Event::Missed { .. } | Event::WrongPlate { .. } => {}
            Event::Finished => {
                sounds.write(Sound::Finish);
                next.set(Screen::Results);
            }
        }
    }
}

fn clear_targets(mut commands: Commands, bodies: Query<Entity, With<TargetBody>>) {
    for body in &bodies {
        commands.entity(body).despawn();
    }
}

fn apply_window_mode(
    settings: Res<Settings>,
    arguments: Res<Arguments>,
    monitors: Query<(Entity, &Monitor)>,
    mut window: Single<&mut Window>,
) {
    let name = arguments.display.as_deref();
    let wanted = monitors
        .iter()
        .find(|(_, monitor)| name.is_some() && monitor.name.as_deref() == name)
        .map(|(entity, _)| MonitorSelection::Entity(entity));
    let mode = if settings.fullscreen {
        WindowMode::BorderlessFullscreen(wanted.unwrap_or(MonitorSelection::Current))
    } else {
        WindowMode::Windowed
    };
    if window.mode != mode {
        window.mode = mode;
    }
    if let Some(monitor) = wanted
        && !settings.fullscreen
        && window.position == WindowPosition::Automatic
    {
        window.position = WindowPosition::Centered(monitor);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce as _;
    use bevy::state::app::StatesPlugin;

    use super::*;
    use crate::players::PlayersPlugin;

    /// The menus, the input and the flow between screens, without the scenes of the games.
    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), StatesPlugin))
            .init_asset::<Font>()
            .init_asset::<StandardMaterial>()
            .insert_resource(Settings::default())
            .insert_resource(Supported(false))
            .init_resource::<Arguments>()
            .init_resource::<Kit>()
            .init_resource::<Frame>()
            .init_resource::<range::Range>()
            .init_resource::<range::Zeroing>()
            .init_resource::<range::Hits>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .add_message::<Sound>()
            .add_plugins((PlayersPlugin, GamePlugin, ui::UiPlugin));
        app.world_mut().spawn(Window::default());
        app
    }

    fn show(app: &mut App, screen: Screen) {
        app.world_mut()
            .resource_mut::<NextState<Screen>>()
            .set(screen);
        app.update();
        assert_eq!(app.world().resource::<State<Screen>>().get(), &screen);
    }

    #[test]
    fn escape_forgets_the_focused_button() {
        let mut app = app();
        show(&mut app, Screen::Games);
        app.world_mut().resource_mut::<Focus>().0 = Some(3);
        app.update();
        assert_eq!(app.world().resource::<Focus>().0, Some(3));

        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Escape);
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<State<Screen>>().get(),
            &Screen::Title
        );
        assert_eq!(app.world().resource::<Focus>().0, None);
    }

    #[test]
    fn the_shot_that_opens_a_game_does_not_fire_in_it() {
        #[derive(Resource, Default)]
        struct Fired(usize);

        for (menu, action, game) in [
            (Screen::Games, Action::Play(Mode::Skim), Screen::Playing),
            (Screen::Games, Action::Play(Mode::Steady), Screen::Playing),
            (Screen::Games, Action::Open(Screen::Range), Screen::Range),
            (
                Screen::Games,
                Action::Explore(Site::Dungeon),
                Screen::Dungeon,
            ),
            (Screen::Games, Action::Explore(Site::Sewer), Screen::Dungeon),
            (Screen::Loads, Action::Shotgun(Load::Slug), Screen::Shotgun),
            (Screen::Loads, Action::Clays, Screen::Shotgun),
        ] {
            let mut app = app();
            app.init_resource::<Fired>().add_systems(
                Update,
                (|mut shots: MessageReader<Shot>, mut fired: ResMut<Fired>| {
                    fired.0 += shots.read().count();
                })
                .run_if(in_state(game)),
            );
            show(&mut app, menu);
            let mut buttons = app.world_mut().query::<(&Action, &mut ComputedNode)>();
            let (_, mut node) = buttons
                .iter_mut(app.world_mut())
                .find(|(other, _)| **other == action)
                .expect("the menu has a button for the game");
            node.size = Vec2::splat(1e4);
            let mut windows = app.world_mut().query::<&mut Window>();
            let mut window = windows.single_mut(app.world_mut()).unwrap();
            window.set_cursor_position(Some(Vec2::splat(100.0)));

            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Left);
            app.update();
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.clear();
            app.update();
            assert_eq!(
                app.world().resource::<State<Screen>>().get(),
                &game,
                "{action:?}"
            );
            app.update();
            assert_eq!(app.world().resource::<Fired>().0, 0, "{action:?}");
        }
    }

    #[test]
    fn a_shot_where_a_target_is_about_to_appear_does_not_strand_its_body() {
        let rules = Rules {
            reflections: false,
            leaning: false,
        };
        let mut round = Round::new(Mode::Skim, 1, rules);
        round.advance(4.0);
        let step = Duration::from_millis(700);
        let next = round.clone().advance(step.as_secs_f32());
        let [Event::Appeared(target)] = next[..] else {
            panic!("one target appears: {next:?}");
        };

        let mut world = World::new();
        let window = Window::default();
        let aspect = window.width() / window.height();
        world.spawn(window);
        let eye = Eye::default();
        let line = target.center - eye.position;
        let glass = eye.position + line * (eye.position.z / -line.z);
        let mut shots = Messages::<Shot>::default();
        shots.write(Shot {
            shooter: Shooter::Mouse,
            aim: screen_point(glass, aspect),
            from: None,
            ago: 0.0,
        });
        let mut time = Time::<()>::default();
        time.advance_by(step);
        world.insert_resource(time);
        world.insert_resource(shots);
        world.insert_resource(round);
        world.insert_resource(eye);
        world.insert_resource(Supported(false));
        world.insert_resource(Settings::default());
        world.init_resource::<Hub>();
        world.init_resource::<Kit>();
        world.init_resource::<Frame>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.init_resource::<Messages<Sound>>();
        world.init_resource::<NextState<Screen>>();
        world.run_system_once(play).unwrap();

        let score = &world.resource::<Round>().scores[0];
        assert_eq!((score.shots, score.hits), (1, 0));
        let bodies = world.query::<&TargetBody>().iter(&world).count();
        assert_eq!(bodies, 1);
    }
}
