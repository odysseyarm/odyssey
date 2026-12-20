use gpui::test::TestWindowExt as _;
use gpui::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Point, Render, Styled as _,
    TestAppContext, Window, WindowAppearance, WindowBounds, WindowOptions, div, px, size,
};
use odyssey_hub_common::device::{
    Device, DeviceAvailability, DeviceGate, DfuMode, EventsTransport, Transport,
};
use odyssey_hub_common::firmware_version::FirmwareVersion;

use super::{Offer, update_available};
use crate::components::firmware_update::FirmwareUpdateManager;
use crate::theme::Palette;

struct OfferPreview {
    current: [u32; 3],
    gate: DeviceGate,
}

impl Render for OfferPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_appearance(WindowAppearance::Dark);
        let device = Device {
            uuid: [0; 6],
            transport: Transport::Usb,
            control: self.gate == DeviceGate::None,
            dfu: DfuMode::None,
            auto_transport: false,
            availability: DeviceAvailability::default(),
            gate: self.gate,
            firmware_identity: FirmwareVersion::default(),
            firmware_version: self.current,
            events_transport: EventsTransport::Wired,
            events_connected: false,
            product_id: 0x5210,
            name: Device::name_bytes(""),
            netcore_version: FirmwareVersion::default(),
            netcore_known: false,
            bootloader_version: FirmwareVersion::default(),
        };
        div()
            .size_full()
            .p_4()
            .bg(p.surface_alt)
            .text_color(p.fg)
            .child(update_available(
                &device,
                None,
                &FirmwareUpdateManager::default(),
                None,
                &Offer {
                    current: self.current,
                    available: "0.1.26-nightly.20261206.t212140.g1210b30776cb",
                    device_type: "legacy-atslite1",
                    vid: 0x1915,
                    pid: 0x5210,
                    held_back: None,
                    net_core_blocked: None,
                    format_blocked: None,
                },
                &p,
            ))
    }
}

#[gpui::test]
async fn long_firmware_versions_keep_update_action_inside_card(cx: &mut TestAppContext) {
    cx.update(gpui::init);
    for width in [360.0, 640.0, 1000.0] {
        for (current, gate) in [
            ([0; 3], DeviceGate::UpdateRequired),
            ([0, 1, 25], DeviceGate::None),
        ] {
            let (window, _) = cx
                .update(|cx| {
                    gpui::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                Point::default(),
                                size(px(width), px(400.0)),
                            ))),
                            ..Default::default()
                        },
                        cx,
                        move |_, cx| cx.new(|_| OfferPreview { current, gate }),
                    )
                })
                .await
                .expect("layout fixture opens");
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let card = window.find("firmware-update-offer").bounds();
                let version = window.find("firmware-offer-version").bounds();
                let action = window.find("update-[00, 00, 00, 00, 00, 00]");
                assert!(action.visible());
                for bounds in [action.bounds(), version] {
                    assert!(
                        bounds.left() >= card.left()
                            && bounds.right() <= card.right()
                            && bounds.top() >= card.top()
                            && bounds.bottom() <= card.bottom(),
                        "{width}: {card:?} / {bounds:?}"
                    );
                }
                assert!(
                    version.right() <= action.bounds().left(),
                    "{width}: text overlaps action"
                );
            })
            .expect("layout fixture remains open");
        }
    }
}
