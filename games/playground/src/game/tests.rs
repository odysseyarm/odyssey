use std::time::Duration;

use bevy::ecs::system::RunSystemOnce as _;
use bevy::state::app::StatesPlugin;
use bevy::time::TimeUpdateStrategy;
use odyssey_hub_client::session::Desktop;
use odyssey_hub_common::device::DeviceGate;

use super::*;
use crate::players::tests::tracker;
use crate::players::{PlayersPlugin, Shooter, Tracker};

/// The menus, the input and the flow between screens, without the scenes of the games.
pub(crate) fn app() -> App {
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
        .init_resource::<range::Hits>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<Sound>()
        .add_plugins((PlayersPlugin, GamePlugin, ui::UiPlugin));
    app.world_mut().spawn(Window::default());
    app
}

pub(crate) fn show(app: &mut App, screen: Screen) {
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
fn the_question_waits_for_a_game_that_has_no_screen() {
    for (running, played_on, mouse_player, asks) in [
        (Screen::Games, None, true, true),
        (Screen::Range, None, true, false),
        (Screen::Results, None, true, false),
        (Screen::Range, Some(ScreenId::new(2)), true, true),
        // Nobody plays it.
        (Screen::Range, None, false, true),
    ] {
        let mut app = app();
        app.world_mut().resource_mut::<Settings>().mouse_player = mouse_player;
        show(&mut app, running);
        app.world_mut()
            .resource_mut::<Hub>()
            .calibrate(&[ScreenId::new(0), ScreenId::new(1)], played_on);
        app.update();
        app.update();
        let shown = app.world().resource::<State<Screen>>().get();
        let expected = if asks { Screen::Choose } else { running };
        assert_eq!(*shown, expected, "{running:?} on {played_on:?}");
    }
}

#[test]
fn the_window_is_on_its_display_before_full_screen() {
    let mut app = app();
    app.world_mut().resource_mut::<Arguments>().display = Some("Second".into());
    let monitor = Monitor {
        name: Some("Second".into()),
        physical_height: 1080,
        physical_width: 1920,
        physical_position: IVec2::new(1920, 0),
        refresh_rate_millihertz: None,
        scale_factor: 1.0,
        video_modes: Vec::new(),
    };
    let second = MonitorSelection::Entity(app.world_mut().spawn(monitor).id());
    let window = |app: &mut App| {
        let mut windows = app.world_mut().query::<&Window>();
        let window = windows.single(app.world()).unwrap();
        (window.position, window.mode)
    };
    app.update();
    let there = WindowPosition::Centered(second);
    assert_eq!(window(&mut app), (there, WindowMode::Windowed));
    app.update();
    let full = WindowMode::BorderlessFullscreen(second);
    assert_eq!(window(&mut app), (there, full));
    app.world_mut().resource_mut::<Settings>().fullscreen = false;
    app.update();
    assert_eq!(window(&mut app), (there, WindowMode::Windowed));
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

/// A round of Skim on a calibrated screen, with a frame every 0.1 s and one player.
fn skim() -> App {
    let mut app = app();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
        100,
    )));
    app.world_mut()
        .resource_mut::<Hub>()
        .calibrate(&[ScreenId::new(0)], None);
    show(&mut app, Screen::Playing);
    let rules = Rules {
        reflections: false,
        leaning: false,
    };
    app.insert_resource(Round::new(Mode::Skim, 1, rules));
    app.world_mut().resource_mut::<Hub>().trackers = vec![tracker(1)];
    app.update();
    app.update();
    app
}

/// Seconds that the round moves on in ten frames.
fn passed(app: &mut App) -> f32 {
    let clock = |app: &App| app.world().resource::<Round>().clock;
    // A change of the players takes effect with the next frame.
    app.update();
    let before = clock(app);
    for _ in 0..10 {
        app.update();
    }
    clock(app) - before
}

#[test]
fn two_players_of_skim_have_numbers() {
    let mut app = skim();
    let second = Shooter::Tracker([2; 6]);
    let number = |app: &App| app.world().resource::<Round>().roster.number(second);
    assert_eq!(number(&app), None);
    let mut hub = app.world_mut().resource_mut::<Hub>();
    hub.trackers.push(tracker(2));
    app.update();
    assert_eq!(number(&app), Some(2));
}

#[test]
fn a_game_waits_for_its_tracker_to_come_back() {
    let mut app = skim();
    assert!((passed(&mut app) - 1.0).abs() < 1e-3);
    app.world_mut().resource_mut::<Hub>().trackers.clear();
    assert!(passed(&mut app).abs() < 1e-6);
    // A tracker that connects again has not aimed yet.
    app.world_mut().resource_mut::<Hub>().trackers = vec![Tracker::new([1; 6])];
    assert!(passed(&mut app).abs() < 1e-6);
    app.world_mut().resource_mut::<Hub>().trackers = vec![tracker(1)];
    assert!((passed(&mut app) - 1.0).abs() < 1e-3);
}

#[test]
fn an_aim_gets_older_while_a_game_waits() {
    let mut app = skim();
    let mut hub = app.world_mut().resource_mut::<Hub>();
    hub.trackers[0].gate = DeviceGate::UpdateRequired;
    let aimed = |app: &App| app.world().resource::<Hub>().trackers[0].aimed().is_some();
    assert!(aimed(&app));
    assert!(passed(&mut app).abs() < 1e-6);
    assert!(!aimed(&app));
}

#[test]
fn a_game_without_players_goes_back_to_the_menu_and_the_clock_runs_there() {
    let mut app = skim();
    app.world_mut().resource_mut::<Hub>().trackers.clear();
    for _ in 0..1190 {
        app.update();
    }
    let shown = |app: &App| *app.world().resource::<State<Screen>>().get();
    assert_eq!(shown(&app), Screen::Playing);
    assert!(app.world().resource::<Time<Virtual>>().is_paused());
    for _ in 0..20 {
        app.update();
    }
    assert_eq!(shown(&app), Screen::Title);
    assert!(!app.world().resource::<Time<Virtual>>().is_paused());
}

#[test]
fn a_game_says_what_a_connected_tracker_has_to_do() {
    let mut app = app();
    app.world_mut()
        .resource_mut::<Hub>()
        .calibrate(&[ScreenId::new(0)], None);
    show(&mut app, Screen::Shotgun);
    app.insert_resource(Clays::new(1));
    let says = |app: &mut App, tracker: Tracker| {
        let mut hub = app.world_mut().resource_mut::<Hub>();
        (hub.desktop, hub.trackers) = (Desktop::Connected, vec![tracker]);
        app.update();
        let mut texts = app.world_mut().query::<&Text>();
        let mut texts = texts.iter(app.world());
        texts.any(|text| text.0 == "Not aimed at the screen")
    };
    assert!(says(&mut app, Tracker::new([1; 6])));
    assert!(!says(&mut app, tracker(1)));
}

#[test]
fn the_range_keeps_its_controls_for_a_tracker_that_is_not_aimed() {
    let mut app = app();
    app.world_mut()
        .resource_mut::<Hub>()
        .calibrate(&[ScreenId::new(0)], None);
    show(&mut app, Screen::Range);
    let mut hub = app.world_mut().resource_mut::<Hub>();
    hub.trackers = vec![Tracker::new([1; 6])];
    app.update();
    let zero = Action::Range(range::Command::Zero([1; 6]));
    let mut buttons = app.world_mut().query::<&Action>();
    assert!(buttons.iter(app.world()).any(|button| *button == zero));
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
    let aspect = aspect(&window);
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
    world.insert_resource(Settings {
        mouse_player: true,
        ..Settings::default()
    });
    world.init_resource::<Hub>();
    world.init_resource::<Kit>();
    world.init_resource::<Frame>();
    world.init_resource::<Assets<StandardMaterial>>();
    world.init_resource::<Messages<Sound>>();
    world.init_resource::<NextState<Screen>>();
    world.run_system_once(play).unwrap();

    let score = &world.resource::<Round>().roster.scores()[0];
    assert_eq!((score.shots, score.hits), (1, 0));
    let bodies = world.query::<&TargetBody>().iter(&world).count();
    assert_eq!(bodies, 1);
}
