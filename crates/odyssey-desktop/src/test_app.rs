//! The app state that view tests need.

use gpui::{AppContext as _, TestAppContext};
use tokio::sync::watch;

use crate::hub::{Hub, HubHandle};
use crate::runtime;
use crate::theme::{ActivePalette, Palette};
use crate::ui_state::UiStateWriter;
use crate::workspace::{Workspace, WorkspaceHandle};

/// Sets up what every view reads: the palette, a hub that isn't connected and the workspace.
pub(crate) fn start(cx: &mut TestAppContext) {
    // Reads that Tokio finishes wake GPUI from its threads.
    cx.executor().allow_parking();
    runtime::start().expect("Tokio runtime starts");
    cx.update(gpui::init);
    cx.update(|cx| {
        cx.set_global(ActivePalette(Palette::for_appearance(
            gpui::WindowAppearance::Light,
        )));
        cx.set_global(UiStateWriter::start());
        let (_, server_ready) = watch::channel(false);
        let hub = cx.new(|cx| Hub::new(server_ready, cx));
        cx.set_global(HubHandle(hub));
        let workspace = cx.new(Workspace::new);
        cx.set_global(WorkspaceHandle(workspace));
    });
}
