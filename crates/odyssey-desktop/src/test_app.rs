//! The app state that view tests need.

use gpui::{AppContext as _, Bounds, Pixels, TestAppContext, Window, px};
use odyssey_hub_common::device::{
    Device, DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;
use tokio::sync::watch;

use crate::hub::{Hub, HubHandle};
use crate::ui_state::UiStateWriter;
use crate::workspace::{Workspace, WorkspaceHandle};
use crate::{runtime, theme};

/// Sets up what every view reads: the theme, a hub that doesn't run and the workspace.
pub(crate) fn start(cx: &mut TestAppContext) {
    // Reads that Tokio finishes wake GPUI from its threads.
    cx.executor().allow_parking();
    runtime::start().expect("Tokio runtime starts");
    cx.update(gpui::init);
    cx.update(|cx| {
        theme::apply(cx);
        cx.set_global(UiStateWriter::start());
        let (_, server) = watch::channel(None);
        let hub = cx.new(|cx| Hub::new(server, cx));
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

/// Where each line of underlined text is. A view under test underlines all its text to be measured,
/// because a frame has the place of each underline but not of the text. GPUI misplaces the underline
/// of text that isn't aligned at the left once it wraps.
pub(crate) fn text_lines(window: &Window) -> Vec<Bounds<Pixels>> {
    let scale = window.scale_factor();
    let lines = window.painted_underlines().into_iter();
    lines
        .map(|line| line.bounds.map(|length| px(length.as_f32() / scale)))
        .collect()
}

/// Whether `inner` is in `outer`, give or take the rounding to whole pixels.
pub(crate) fn inside(inner: Bounds<Pixels>, outer: Bounds<Pixels>) -> bool {
    let outer = outer.dilate(px(1.0));
    outer.contains(&inner.origin) && outer.contains(&inner.bottom_right())
}
