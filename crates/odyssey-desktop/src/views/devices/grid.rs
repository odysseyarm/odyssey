//! Every device as a tile with its picture: trackers, dongles, marker boards and shot sensors.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use odyssey_hub_common::accessory::AccessoryRadio;
use odyssey_hub_common::device::Transport;

use super::entry::{Entry, Filter, shown};
use super::{DevicesEvent, DevicesView, Open};
use crate::components::art::{self, picture};
use crate::components::firmware_update::updating_device_row;
use crate::components::ui::{self, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::theme::{Palette, RADIUS_LG};
use crate::views::device_label::{bonded_tracker_name, has_address, transport_name};

/// Up to this many trackers are easy to tell apart by their pictures.
pub(super) const FEW: usize = 5;
const TILE_WIDTH: f32 = 290.0;
const TILE_HEIGHT: f32 = 272.0;
const PICTURE_WIDTH: f32 = 190.0;
/// The window width that the menu and the margins of the page take.
const BESIDE: f32 = 136.0;
const MOST_COLUMNS: f32 = 4.0;

/// One device among the others.
pub(super) struct Tile {
    pub(super) id: SharedString,
    pub(super) name: String,
    pub(super) drawing: AnyElement,
    pub(super) states: Vec<Div>,
    pub(super) note: Option<String>,
    pub(super) opens: Open,
    pub(super) zero: Option<ui::Button>,
}

impl DevicesView {
    /// Whether the trackers show as a table, in which several can be changed at once.
    pub(super) fn lists_trackers(&self, cx: &gpui::App) -> bool {
        let trackers = self.hub.read(cx).devices.len();
        self.list.unwrap_or(trackers > FEW) && trackers > 0
    }

    /// Everything that is connected or paired.
    pub(super) fn all_devices(
        &self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Vec<AnyElement> {
        let mut parts = Vec::new();
        let updating = self.manager.get_visible_updates();
        parts.extend(
            updating
                .iter()
                .filter(|uuid| !self.rows.contains_key(*uuid))
                .map(|uuid| updating_device_row(*uuid, &self.manager, p)),
        );
        let mut tiles = Vec::new();
        if self.lists_trackers(cx) {
            parts.push(self.list_card(window, p, cx).into_any_element());
        } else {
            for entry in shown(self.entries(cx), Filter::All, "") {
                tiles.push(self.tracker_tile(entry, p, cx));
            }
        }
        tiles.extend(self.absent_trackers(p, cx));
        tiles.extend(self.connection_tiles(p, cx));
        tiles.extend(
            self.accessories
                .update(cx, |accessories, cx| accessories.listed(p, cx))
                .into_iter()
                .map(|accessory| Tile {
                    id: format!("accessory-{}", hex::encode(accessory.id)).into(),
                    drawing: if accessory.is_board {
                        picture(art::Device::MarkerBoard, PICTURE_WIDTH)
                            .dimmed(!accessory.reachable)
                            .into_any_element()
                    } else {
                        icon(Icon::Viewfinder, 84.0, p.fg_faint).into_any_element()
                    },
                    name: accessory.name,
                    states: vec![accessory.status],
                    note: accessory.note,
                    opens: Open::Accessory(accessory.id),
                    zero: None,
                }),
        );
        if self.hub.read(cx).devices.is_empty() && updating.is_empty() {
            parts.push(Self::no_tracker(p, cx));
        }
        if !tiles.is_empty() {
            let room = f32::from(window.viewport_size().width) - BESIDE;
            let columns = (room / TILE_WIDTH).floor().clamp(1.0, MOST_COLUMNS);
            let tiles: Vec<_> = tiles
                .into_iter()
                .map(|tile| Self::tile(tile, p, cx))
                .collect();
            parts.push(
                div()
                    .grid()
                    .grid_cols(columns as u16)
                    .gap_4()
                    .children(tiles)
                    .into_any_element(),
            );
        }
        parts
    }

    fn no_tracker(p: &Palette, cx: &mut Context<'_, Self>) -> AnyElement {
        ui::card(p)
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_6()
            .child(picture(art::Device::Tracker, PICTURE_WIDTH).dimmed(true))
            .child(
                div()
                    .flex_1()
                    .min_w(px(280.0))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(ui::card_title(p, "No tracker connected"))
                    .child(div().text_sm().text_color(p.fg_muted).child(
                        "Plug one into this computer with its USB cable, or select Add a device to pair it with a dongle.",
                    ))
                    .child(
                        button(
                            "open-usb-diagnostics",
                            "Tracker plugged in, but not here?",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(DevicesEvent::UsbDiagnostics))),
                    ),
            )
            .into_any_element()
    }

    fn tracker_tile(&self, entry: Entry, p: &Palette, cx: &Context<'_, Self>) -> Tile {
        let uuid = entry.uuid;
        let id = hex::encode(uuid);
        let warned = entry.problem.is_some();
        let mut states = vec![if let Some(problem) = entry.problem {
            ui::status(Icon::Warning, p.warning_ink, problem, p)
        } else {
            let glyph = match entry.transport {
                Transport::Usb => Icon::Usb,
                Transport::UsbMux => Icon::Bluetooth,
                Transport::UdpMux | Transport::Unknown => Icon::Network,
            };
            ui::status(glyph, p.success_ink, transport_name(entry.transport), p)
        }];
        states.extend(
            entry
                .battery
                .map(|(percent, charging)| ui::battery(percent, charging, p)),
        );
        let zero = button(
            SharedString::from(format!("zero-{id}")),
            "Zero",
            ButtonKind::Secondary,
            p,
        )
        .icon_only(Icon::Aim);
        Tile {
            id: format!("device-{id}").into(),
            name: entry.name,
            drawing: picture(art::Device::Tracker, PICTURE_WIDTH).into_any_element(),
            states,
            note: entry
                .note
                .or_else(|| (self.several_places(cx) && !warned).then_some(entry.place)),
            opens: Open::Tracker(uuid),
            zero: Some(self.zeroes(zero, uuid, cx)),
        }
    }

    /// Trackers that are paired with a dongle here, but turned off or out of range.
    fn absent_trackers(&self, p: &Palette, cx: &Context<'_, Self>) -> Vec<Tile> {
        let hub = self.hub.read(cx);
        let mut tiles = Vec::new();
        for dongle in &hub.dongles {
            for tracker in &dongle.bonded_trackers {
                let here = |device| has_address(device, tracker.address);
                if hub.devices.iter().any(here) {
                    continue;
                }
                tiles.push(Tile {
                    id: format!("absent-{}", hex::encode(tracker.address)).into(),
                    name: bonded_tracker_name(tracker, &hub.devices)
                        .unwrap_or_else(|| "Tracker".into()),
                    drawing: picture(art::Device::Tracker, PICTURE_WIDTH)
                        .dimmed(true)
                        .into_any_element(),
                    states: vec![ui::status(Icon::Info, p.fg_muted, "Not connected", p)],
                    note: None,
                    opens: Open::Connection(AccessoryRadio::Dongle {
                        id: dongle.id.clone(),
                    }),
                    zero: None,
                });
            }
        }
        tiles
    }

    fn tile(tile: Tile, p: &Palette, cx: &Context<'_, Self>) -> AnyElement {
        let label = SharedString::from(tile.name);
        let hover = p.surface_hover;
        let open = |opens: Open| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                cx.stop_propagation();
                this.show(opens.clone(), cx);
            })
        };
        let settings = button(
            SharedString::from(format!("{}-settings", tile.id)),
            format!("Settings of {label}"),
            ButtonKind::Secondary,
            p,
        )
        .icon_only(Icon::Settings)
        .on_click(open(tile.opens.clone()));
        div()
            .id(tile.id)
            .test_support()
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .h(px(TILE_HEIGHT))
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .px_5()
            .py_4()
            .rounded(px(RADIUS_LG))
            .bg(p.surface)
            .cursor_pointer()
            .hover(move |tile| tile.bg(hover))
            .on_click(open(tile.opens))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.fg_strong)
                    .child(label),
            )
            .child(div().flex().flex_wrap().gap_x_4().children(tile.states))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(tile.drawing),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(p.fg_muted)
                            .children(tile.note),
                    )
                    .when_some(tile.zero, gpui::ParentElement::child)
                    .child(settings),
            )
            .into_any_element()
    }
}
