//! Odyssey Playground: small games in a ray-traced lagoon behind the glass of the player's
//! screen, and a shooting range.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod game;
mod hub;
mod optics;
mod plates;
mod players;
mod range;
mod rules;
mod scene;
mod settings;
mod sound;
mod theme;
mod trace;
mod ui;
mod window;

use bevy::diagnostic::LogDiagnosticsPlugin;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::window::PresentMode;

fn main() -> AppExit {
    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "Odyssey Playground".into(),
            name: Some("com.odysseyarm.playground".into()),
            resolution: (1600, 900).into(),
            present_mode: PresentMode::AutoVsync,
            ..default()
        }),
        ..default()
    }))
    .insert_resource(settings::Settings::load())
    .add_plugins((
        trace::TracePlugin,
        players::PlayersPlugin,
        game::GamePlugin,
        range::RangePlugin,
        scene::ScenePlugin,
        ui::UiPlugin,
        sound::SoundPlugin,
    ));
    match hub::Link::open() {
        Ok(link) => {
            app.insert_resource(link);
        }
        Err(error) => error!("trackers are not available: {error}"),
    }
    if std::env::args().any(|argument| argument == "--timing") {
        app.add_plugins((RenderDiagnosticsPlugin, LogDiagnosticsPlugin::default()));
    }
    app.run()
}
