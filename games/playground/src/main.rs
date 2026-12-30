//! Odyssey Playground: small games in a ray-traced lagoon behind the glass of the player's
//! screen, a dungeon, a sewer, a shooting range, and a shotgun field.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod absence;
mod beam;
mod curtain;
mod dice;
mod dungeon;
mod flashlight;
mod game;
mod mips;
mod optics;
mod plates;
mod players;
mod range;
mod roster;
mod rules;
mod scene;
mod settings;
mod shotgun;
mod sound;
mod theme;
mod trace;
mod ui;
mod wav;
mod window;

use bevy::diagnostic::LogDiagnosticsPlugin;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::window::PresentMode;
use odyssey_common::ScreenId;
use odyssey_hub_client::session::Session;

/// The launch arguments Odyssey Desktop passes to a game.
#[derive(Resource, Debug, Default, PartialEq)]
pub(crate) struct Arguments {
    /// Screen id to play on. It wins over the saved choice.
    pub(crate) screen: Option<ScreenId>,
    /// Operating system name of the monitor to open on.
    pub(crate) display: Option<String>,
}

impl Arguments {
    fn parse(arguments: impl Iterator<Item = String>) -> Self {
        let mut parsed = Self::default();
        let mut arguments = arguments.peekable();
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next_if(|value| !value.starts_with("--"));
            match argument.as_str() {
                "--odyssey-screen" => {
                    let value = value();
                    let id = value.as_deref().and_then(|value| value.parse().ok());
                    let id = id.map(ScreenId::new).filter(|id| id.is_tracked());
                    if id.is_none() {
                        warn!("ignoring --odyssey-screen {value:?}: not a screen id");
                    }
                    parsed.screen = id.or(parsed.screen);
                }
                "--odyssey-display" => parsed.display = value(),
                _ => {}
            }
        }
        parsed
    }
}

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
    .insert_resource(Arguments::parse(std::env::args().skip(1)))
    .add_plugins((
        trace::TracePlugin,
        players::PlayersPlugin,
        game::GamePlugin,
        range::RangePlugin,
        shotgun::ShotgunPlugin,
        dungeon::DungeonPlugin,
        scene::ScenePlugin,
        curtain::CurtainPlugin,
        ui::UiPlugin,
        sound::SoundPlugin,
    ));
    match Session::new() {
        Ok(session) => {
            app.insert_resource(players::Link(session));
        }
        Err(error) => error!("trackers are not available: {error}"),
    }
    if std::env::args().any(|argument| argument == "--timing") {
        app.add_plugins((RenderDiagnosticsPlugin, LogDiagnosticsPlugin::default()));
    }
    app.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_screen_argument_is_ignored() {
        for (line, screen, display) in [
            ("", None, None),
            ("--odyssey-screen 0", Some(0), None),
            ("--timing --odyssey-screen 5", Some(5), None),
            ("--odyssey-screen 6", None, None),
            ("--odyssey-screen -1", None, None),
            ("--odyssey-screen two", None, None),
            ("--odyssey-screen", None, None),
            (
                "--odyssey-screen --odyssey-display DP-1",
                None,
                Some("DP-1"),
            ),
            (
                "--odyssey-display DP-1 --odyssey-screen 1",
                Some(1),
                Some("DP-1"),
            ),
        ] {
            let parsed = Arguments::parse(line.split_whitespace().map(str::to_owned));
            let display = display.map(str::to_owned);
            let screen = screen.map(ScreenId::new);
            assert_eq!(parsed, Arguments { screen, display }, "{line:?}");
        }
    }
}
