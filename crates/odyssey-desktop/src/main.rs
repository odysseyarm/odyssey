//! Odyssey Desktop, the app for setting up trackers, screens and accessories.
//!
//! `main` reads the command line (see `cli`), starts the async runtime, finishes any camera SDK
//! removal left from the last run, and opens the main window through `shell::launch`, which also
//! runs the hub server and its connection for as long as the app is open.

#![windows_subsystem = "windows"]
#![expect(
    elided_lifetimes_in_paths,
    reason = "GPUI writes its borrowed contexts as `Context<Self>` in every signature"
)]

use std::io::Write as _;

mod app_update;
mod cli;
mod components;
mod config_corruption;
mod games;
mod hub;
mod logging;
mod paths;
mod remote;
mod runtime;
mod scale_board;
mod screen_groups;
mod sdk_install;
mod server_status;
mod shell;
#[cfg(all(test, feature = "ui-automation"))]
mod test_app;
mod theme;
mod tray;
mod ui_state;
mod views;
mod window_visibility;
mod workspace;

/// Renders diagnostics only when an error becomes a cloneable UI-state message.
fn error_message(error: &eros::ErrorUnion) -> String {
    use std::fmt::Write as _;

    let mut message = String::new();
    for context in error.contexts().rev() {
        let _ = write!(message, "{}: ", context.value());
    }
    let _ = write!(message, "{error}");
    message
}

#[cfg(feature = "sim")]
fn take_sim_flags(args: &mut Vec<String>) {
    let flags =
        odyssey_hub_server::sim::Flags::take(args, std::env::var("ODYSSEY_SIM").ok().as_deref());
    if flags.temp_config
        && let Err(error) = odyssey_hub_server::sim::use_temp_config()
    {
        tracing::error!("Could not set up temporary settings: {error}");
        std::process::exit(1);
    }
    cli::set_server_options(flags.server_options());
}

fn main() {
    logging::init();
    #[cfg_attr(
        not(feature = "sim"),
        expect(unused_mut, reason = "only simulator builds take flags out")
    )]
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(feature = "sim")]
    take_sim_flags(&mut args);
    match cli::parse(args) {
        Ok(cli::Command::Run) => {}
        Ok(cli::Command::Calibrate(args)) => cli::set_pending_calibrate(args),
        Ok(cli::Command::Help) => {
            // The Windows build has no console, so ignore a closed stdout.
            let _ = writeln!(std::io::stdout(), "{}", cli::USAGE);
            return;
        }
        Err(e) => {
            tracing::error!("{e}");
            let _ = writeln!(std::io::stderr(), "odyssey-desktop: {e}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    }

    if let Err(error) = runtime::start() {
        tracing::error!("Could not start the async runtime: {error}");
        std::process::exit(1);
    }

    // A downloaded camera SDK that could not be removed or replaced while it was
    // loaded is dealt with here, before anything can load it again.
    sdk_install::finish_pending();

    let app = gpui::application().with_assets(gpui::assets::Assets);
    app.on_reopen(shell::activate_main);
    app.run(shell::launch);
}
