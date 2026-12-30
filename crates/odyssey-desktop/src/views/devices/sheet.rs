//! The page of one device: what it is at the left, and what can be changed at the right.

use gpui::component::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement as _, Styled as _, Window, div, px,
};

use super::{DevicesView, Open};
use crate::components::art::{self, picture};
use crate::components::firmware_update::updating_device_row;
use crate::components::ui::{self, AlertKind, Button, ButtonKind, button};
use crate::components::wizard::{Icon, icon};
use crate::theme::Palette;

/// Below this window width the settings go under the picture instead of beside it.
const NARROW: f32 = 960.0;
const PICTURE_WIDTH: f32 = 280.0;
const LEFT_WIDTH: f32 = 340.0;

#[derive(Default)]
pub(in crate::views) struct Sheet {
    pub(in crate::views) facts: Vec<(&'static str, AnyElement)>,
    /// What needs attention, such as a firmware update.
    pub(in crate::views) notices: Vec<AnyElement>,
    pub(in crate::views) action: Option<Button>,
    pub(in crate::views) rows: Vec<AnyElement>,
    /// What most people never need, over the whole width.
    pub(in crate::views) below: Vec<AnyElement>,
}

/// A value among the facts of a [`Sheet`].
pub(in crate::views) fn fact(text: impl Into<gpui::SharedString>) -> AnyElement {
    div().child(text.into()).into_any_element()
}

fn drawn(device: art::Device, there: bool) -> AnyElement {
    picture(device, PICTURE_WIDTH)
        .dimmed(!there)
        .into_any_element()
}

impl Sheet {
    fn show(self, drawing: AnyElement, window: &Window, p: &Palette) -> Vec<AnyElement> {
        let narrow = window.viewport_size().width < px(NARROW);
        let left = ui::card(p)
            .gap_4()
            .child(div().flex().justify_center().child(drawing))
            .child(ui::facts(p, self.facts))
            .children(self.notices.into_iter().map(|notice| div().child(notice)))
            .children(self.action);
        let mut parts = vec![
            div()
                .flex()
                .gap_4()
                .when(narrow, gpui::Styled::flex_col)
                .when(!narrow, gpui::Styled::items_start)
                .child(if narrow {
                    left
                } else {
                    left.flex_none().w(px(LEFT_WIDTH))
                })
                .when(!self.rows.is_empty(), |columns| {
                    columns.child(ui::rows(p, self.rows).flex_1().min_w_0())
                })
                .into_any_element(),
        ];
        parts.extend(self.below);
        parts
    }
}

impl DevicesView {
    /// The way back, and the name of what is open.
    fn sheet_header(title: impl IntoElement, p: &Palette, cx: &Context<'_, Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(40.0))
            .child(
                button("devices-back", "Back to Devices", ButtonKind::Secondary, p)
                    .icon_only(Icon::Back)
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            )
            .child(title)
    }

    /// The header and content of what is open. `None` shows every device.
    pub(super) fn open_page(
        &self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<'_, Self>,
    ) -> Option<(Div, Vec<AnyElement>)> {
        let titled = |title: String, cx: &Context<'_, Self>| {
            Self::sheet_header(ui::page_title(p, title), p, cx)
        };
        Some(match self.open.clone()? {
            Open::Add => (titled("Add a device".into(), cx), self.add_page(p, cx)),
            Open::Tracker(uuid) => {
                let Some(row) = self.rows.get(&uuid).cloned() else {
                    let name = self.hub.read(cx).name_of(uuid);
                    let updating = self.manager.get_visible_updates().contains(&uuid);
                    let sheet = Sheet {
                        notices: vec![if updating {
                            updating_device_row(uuid, &self.manager, p)
                        } else {
                            ui::alert(
                                AlertKind::Info,
                                p,
                                "Not connected. Turn it on and keep it within range, or connect it by USB.",
                            )
                            .into_any_element()
                        }],
                        ..Sheet::default()
                    };
                    let tracker = drawn(art::Device::Tracker, updating);
                    return Some((titled(name, cx), sheet.show(tracker, window, p)));
                };
                let title = row.update(cx, |row, cx| row.title(p, cx));
                let sheet = self.tracker_sheet(uuid, &row, p, cx);
                (
                    Self::sheet_header(title, p, cx),
                    sheet.show(drawn(art::Device::Tracker, true), window, p),
                )
            }
            Open::Connection(radio) => {
                let (name, sheet) = self.connection_sheet(&radio, p, cx)?;
                let drawing = if matches!(
                    radio,
                    odyssey_hub_common::accessory::AccessoryRadio::Dongle { .. }
                ) {
                    drawn(art::Device::Dongle, true)
                } else {
                    icon(Icon::Bluetooth, 120.0, p.fg_faint).into_any_element()
                };
                (titled(name, cx), sheet.show(drawing, window, p))
            }
            Open::Accessory(id) => {
                let (listed, sheet) = self
                    .accessories
                    .update(cx, |accessories, cx| accessories.sheet(id, p, cx))?;
                let drawing = if listed.is_board {
                    drawn(art::Device::MarkerBoard, listed.reachable)
                } else {
                    icon(Icon::Viewfinder, 120.0, p.fg_faint).into_any_element()
                };
                (titled(listed.name, cx), sheet.show(drawing, window, p))
            }
        })
    }

    /// Everything that can be paired: a tracker with a dongle, and the accessories nearby.
    fn add_page(&self, p: &Palette, cx: &mut Context<'_, Self>) -> Vec<AnyElement> {
        let mut parts: Vec<AnyElement> = self
            .pairing_card(cx)
            .map(IntoElement::into_any_element)
            .into_iter()
            .collect();
        parts.push(
            self.accessories
                .update(cx, |accessories, cx| accessories.nearby(p, cx))
                .into_any_element(),
        );
        parts
    }
}

/// The field that renames a device, with its buttons.
pub(super) fn rename_field(
    input: &gpui::Entity<gpui::component::input::InputState>,
    save: Button,
    cancel: Button,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(280.0)).child(Input::new(input)))
        .child(save)
        .child(cancel)
}
