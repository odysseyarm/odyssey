//! Directories for files Desktop owns: its logs, a downloaded camera SDK, and installed games.

use std::path::PathBuf;

/// Name of the app's directory under %LOCALAPPDATA%.
const APP_DIR_NAME: &str = "Odyssey.Desktop";

/// Root for desktop-owned files. Hub-domain data such as device offsets and
/// calibrations lives under `odyssey_hub_common`'s `app_dirs2` identity instead, so
/// uninstalling the app leaves it in place.
fn app_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join(APP_DIR_NAME))
}

/// Where the app's log files go: `%LOCALAPPDATA%\Odyssey.Desktop\logs` when
/// `LOCALAPPDATA` is set, as on Windows, otherwise `$XDG_STATE_HOME/odyssey-desktop/logs`
/// with the XDG default of `~/.local/state` when that variable is unset or empty.
pub(crate) fn log_dir() -> Option<PathBuf> {
    app_root().map(|dir| dir.join("logs")).or_else(|| {
        let state = xdg_dir("XDG_STATE_HOME", "state")?;
        Some(state.join("odyssey-desktop").join("logs"))
    })
}

/// An XDG base directory: `$variable`, or `~/.local/<fallback>` when that variable is unset or
/// not an absolute path.
fn xdg_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local").join(fallback))
        })
}

/// Where a downloaded Orbbec SDK is kept (see `sdk_install`).
pub(crate) fn orbbec_sdk_dir() -> Option<PathBuf> {
    app_root().map(|dir| dir.join("orbbec-sdk"))
}

/// The folder of installed games: `%LOCALAPPDATA%\Odyssey.Desktop\games` when `LOCALAPPDATA` is
/// set, as on Windows, otherwise `$XDG_DATA_HOME/odyssey-desktop/games` with the XDG default of
/// `~/.local/share`.
pub(crate) fn games_dir() -> Option<PathBuf> {
    app_root().map(|dir| dir.join("games")).or_else(|| {
        let data = xdg_dir("XDG_DATA_HOME", "share")?;
        Some(data.join("odyssey-desktop").join("games"))
    })
}
