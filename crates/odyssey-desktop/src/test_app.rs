//! The app state that view tests need.

use gpui::{AppContext as _, TestAppContext};
use odyssey_hub_common::device::{
    Device, DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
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

/// A connected tracker for the views that need one.
pub(crate) fn tracker(uuid: [u8; 6]) -> Device {
    Device {
        uuid,
        transport: Transport::Usb,
        control: true,
        dfu: DfuMode::None,
        auto_transport: false,
        availability: DeviceAvailability::default(),
        gate: DeviceGate::None,
        firmware_identity: FirmwareVersion::default(),
        firmware_version: [0; 3],
        events_transport: EventsTransport::Wired,
        events_connected: true,
        product_id: 0x5211,
        name: Device::name_bytes(""),
        netcore_version: FirmwareVersion::default(),
        netcore_known: false,
        bootloader_version: FirmwareVersion::default(),
    }
}
