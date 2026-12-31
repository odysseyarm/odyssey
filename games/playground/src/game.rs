//! The flow between screens, and the shots of a round.

use bevy::prelude::*;
use bevy::window::{Monitor, MonitorSelection, WindowMode};
use odyssey_common::ScreenId;

use crate::absence::wait_for_players;
use crate::dungeon::{Run, Site};
use crate::graphics::Level;
use crate::players::{Hub, ReadInput, Shot, Target, View};
use crate::rules::{Event, Mode, Round, Rules};
use crate::scene::{self, Kit, TargetBody};
use crate::settings::{Setting, Settings};
use crate::shotgun::{self, Clays, Load};
use crate::sound::Sound;
use crate::trace::{Frame, Supported};
use crate::ui::{self, Focus, Popup, Press};
use crate::window::{Eye, aspect, glass_point, screen_point};
use crate::{Arguments, range};

#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(crate) enum Screen {
    #[default]
    Title,
    Games,
    Connection,
    Settings,
    Graphics,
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
    /// Where Escape goes, and a game that everyone has left.
    pub(crate) const fn back(self) -> Option<Self> {
        match self {
            Self::Title => None,
            Self::Range | Self::Loads | Self::Shotgun | Self::Dungeon => Some(Self::Games),
            Self::Games
            | Self::Connection
            | Self::Settings
            | Self::Graphics
            | Self::Playing
            | Self::Results
            | Self::Quit
            | Self::Choose => Some(Self::Title),
        }
    }

    pub(crate) const fn traits(self) -> Traits {
        let (buttons, plays, lagoon, game) = match self {
            Self::Title
            | Self::Games
            | Self::Connection
            | Self::Settings
            | Self::Graphics
            | Self::Loads
            | Self::Results
            | Self::Quit
            | Self::Choose => (true, false, true, false),
            Self::Playing => (false, true, true, true),
            Self::Range => (true, true, false, false),
            Self::Shotgun | Self::Dungeon => (false, true, false, true),
        };
        Traits {
            buttons,
            plays,
            lagoon,
            game,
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
    /// It has an end, and no buttons. The range is not a game.
    pub(crate) game: bool,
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
    Choose(ScreenId),
    Quit,
}

pub(crate) struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        app.init_state::<Screen>()
            .add_systems(PreUpdate, wait_for_players.after(ReadInput))
            .add_systems(
                Update,
                (
                    leave_with_escape,
                    ask,
                    act,
                    play.run_if(in_state(Screen::Playing)),
                    apply_window_mode,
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

/// Opens the question while the screen is unknown, and closes it once only one is left. A game that
/// the mouse plays without a screen goes on, and its results are shown before the question.
fn ask(
    hub: Res<Hub>,
    settings: Res<Settings>,
    screen: Res<State<Screen>>,
    mut next: ResMut<NextState<Screen>>,
) {
    if hub.target == Target::Ask {
        let waits =
            settings.mouse_player && (screen.traits().plays || *screen.get() == Screen::Results);
        if hub.had_screen() || !waits {
            next.set_if_different(Screen::Choose);
        }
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
                let run = Run::new(site, seed, &hub.present(&settings));
                start(&mut commands, &mut next, Screen::Dungeon, run);
            }
            Action::Step(setting, up) => Settings::step(&mut settings, setting, up),
            Action::Range(_) => {}
            Action::Choose(id) => {
                // The player's choice also replaces the screen the game was launched for.
                arguments.screen = None;
                hub.play_on(id);
                settings.play_on(id);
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
        reflections: supported.0 && settings.graphics().ray_tracing > Level::Off,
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
    let aspect = aspect(&window);
    let mut events = round.seat(&hub.present(&settings), aspect, hub.sight());
    for shot in shots.read().filter(|shot| shot.counts(&settings)) {
        let color = hub.color(shot.shooter);
        let glass = glass_point(shot.aim, aspect);
        let (path, results) = round.shoot(shot.shooter, eye.position, glass, shot.ago);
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
                        ui::mark(shot.aim, round.roster.number(shot.shooter), color),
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
            Event::Started | Event::TimeUp => {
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

/// Puts the window on the display that the launch argument names, in the mode of the settings.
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
    // A window that leaves full screen goes back to where it was before. So it moves to its display
    // first, and full screen starts with the next update.
    if let Some(monitor) = wanted
        && window.position == WindowPosition::Automatic
    {
        window.position = WindowPosition::Centered(monitor);
        return;
    }
    let mode = if settings.fullscreen {
        WindowMode::BorderlessFullscreen(wanted.unwrap_or(MonitorSelection::Current))
    } else {
        WindowMode::Windowed
    };
    if window.mode != mode {
        window.mode = mode;
    }
}

#[cfg(test)]
pub(crate) mod tests;
