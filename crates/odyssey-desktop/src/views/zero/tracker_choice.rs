//! The trackers to switch to, above the controls of the chosen one.

use gpui::component::input::Input;
use gpui::{
    Context, Div, InteractiveElement as _, ParentElement as _, Stateful, Styled as _, div, px,
};
use odyssey_hub_common::device::Device;

use super::ZeroView;
use crate::components::scroll::scroll_area;
use crate::components::ui::{ButtonKind, RING, button};
use crate::theme::Palette;
use crate::views::device_label::{FEW_TRACKERS, device_label_in, other_trackers};

/// Shows about four trackers, and part of the next one, so the controls stay on the screen.
const LIST_HEIGHT: f32 = 140.;

impl ZeroView {
    /// The chosen tracker as the hub lists it now, or as it was before it disconnected.
    pub(super) fn chosen(&self) -> Option<&Device> {
        let mut devices = self.devices.iter().chain(&self.known);
        devices.find(|device| self.selected_device == Some(device.uuid))
    }

    /// The chosen tracker stays on top. The others get a button each, or with more than a few, a
    /// search and a list that scrolls in its own space. A tracker that disconnects keeps its place,
    /// so nothing moves.
    pub(super) fn tracker_choice(
        &self,
        sidebar: Stateful<Div>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let few = self.known.len() <= FEW_TRACKERS;
        let chosen = self.chosen().map_or_else(
            || "No tracker chosen".to_owned(),
            |device| device_label_in(device, &self.known),
        );
        let sidebar = sidebar.child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child(chosen),
        );
        let switch = |uuid: [u8; 6], label: String, cx: &mut Context<Self>| {
            let id =
                u64::from_le_bytes([uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5], 0, 0]);
            let connected = self
                .devices
                .iter()
                .any(|device| device.uuid == uuid && device.events_connected);
            button(("zero-tracker", id), label, ButtonKind::Ghost, p)
                .small()
                .disabled(!connected)
                .on_click(cx.listener(move |zero, _, window, cx| {
                    zero.workspace
                        .update(cx, |workspace, cx| workspace.select_device(uuid, cx));
                    zero.sync_selection(cx);
                    zero.refresh_readiness(cx);
                    zero.tracker_search
                        .update(cx, |search, cx| search.set_value("", window, cx));
                    zero.focus.focus(window, cx);
                }))
        };
        let search = if few {
            String::new()
        } else {
            self.tracker_search.read(cx).value().to_string()
        };
        let others = other_trackers(&self.known, self.selected_device, &search);
        if few {
            return sidebar.children(
                others
                    .into_iter()
                    .map(|(label, device)| switch(device.uuid, format!("Switch to {label}"), cx)),
            );
        }
        let none = others.is_empty().then(|| {
            div()
                .text_sm()
                .text_color(p.fg_muted)
                .child("No other tracker matches.")
        });
        let others: Vec<_> = others
            .into_iter()
            .map(|(label, device)| switch(device.uuid, label, cx).align_start())
            .collect();
        sidebar
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_muted)
                    .child("Switch to another tracker:"),
            )
            .child(Input::new(&self.tracker_search).cleanable(true))
            .children(none)
            .child(
                div().flex_shrink_0().child(scroll_area(
                    "zero-trackers-scroll",
                    div().m(px(-RING)),
                    div()
                        .id("zero-trackers")
                        .p(px(RING))
                        .max_h(px(LIST_HEIGHT))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(others),
                )),
            )
    }
}
