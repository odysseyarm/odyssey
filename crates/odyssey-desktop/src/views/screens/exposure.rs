//! The form that sets the exposure and gain that trackers on a screen share.

use gpui::{Context, Div, FontWeight, ParentElement as _, Styled as _, Task, Window, div};
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_common::config::ScreenGroupId;
use odyssey_hub_common::device::Device;

use super::ScreensView;
use crate::components::sensor_settings::{ExposureGain, read_live_exposure};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;

/// Reading the exposure the camera uses right now, for the form.
#[derive(Default)]
pub(super) struct CurrentExposure {
    busy: bool,
    error: Option<String>,
    task: Option<Task<()>>,
}

impl ScreensView {
    pub(super) fn selected_tracker(&self, cx: &Context<Self>) -> Option<Device> {
        let uuid = self.workspace.read(cx).selected_device?;
        let hub = self.hub.read(cx);
        hub.devices
            .iter()
            .find(|device| device.uuid == uuid)
            .cloned()
    }

    fn tracker_client(&self, cx: &Context<Self>) -> Option<DeviceClient> {
        let device = self
            .selected_tracker(cx)
            .filter(|device| device.events_connected)?;
        Some(self.hub.read(cx).client()?.device(device))
    }

    /// A group without an exposure starts from what the tracker chosen on Home uses.
    pub(super) fn edit_exposure(
        &mut self,
        group: ScreenGroupId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel(cx);
        let shown = self.groups.read(cx).group(group);
        let preset = shown.and_then(|group| group.exposure);
        self.editing_exposure = Some(group);
        if let Some(preset) = preset.and_then(ExposureGain::from_preset) {
            self.exposure.show(preset, window, cx);
        } else {
            self.exposure.suggest(ExposureGain::shipped(), window, cx);
            self.use_current_values(window, cx);
        }
    }

    fn clear_exposure_error(&mut self, cx: &mut Context<Self>) {
        self.current.error = None;
        self.groups.update(cx, ScreenGroups::clear_error);
    }

    /// Moves the sliders to what the camera uses right now, such as what auto exposure settled on.
    fn use_current_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.tracker_client(cx) else {
            return;
        };
        self.current.busy = true;
        self.clear_exposure_error(cx);
        cx.notify();
        let read = runtime::spawn(async move { read_live_exposure(&client).await });
        self.current.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.current.busy = false;
                if let Ok(Ok(live)) = result {
                    this.exposure.suggest(live, window, cx);
                } else {
                    tracing::warn!("Could not read the exposure in use");
                    this.current.error =
                        Some("Couldn't read the tracker's exposure. Try again.".into());
                }
                cx.notify();
            });
        }));
    }

    fn save_exposure(&mut self, group: ScreenGroupId, cx: &mut Context<Self>) {
        let chosen = self.exposure.values(cx);
        self.checking = Some(group);
        self.clear_exposure_error(cx);
        self.groups.update(cx, |groups, cx| {
            groups.set_exposure(group, chosen.into(), cx);
        });
    }

    pub(super) fn exposure_form(
        &self,
        group: ScreenGroupId,
        p: &Palette,
        cx: &Context<Self>,
    ) -> Div {
        let groups = self.groups.read(cx);
        let busy = groups.pending() || self.current.busy;
        let error = self
            .current
            .error
            .clone()
            .or_else(|| groups.error().map(ToOwned::to_owned));
        let small = |id: &'static str, label: &'static str, kind: ButtonKind| {
            button(id, label, kind, p).small().disabled(busy)
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .border_t_1()
            .border_color(p.line)
            .pt_3()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.fg_strong)
                    .child("Camera brightness"),
            )
            .children(self.exposure.rows(busy, p, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        small("exposure-current", "Use current values", ButtonKind::Ghost)
                            .disabled(busy || self.tracker_client(cx).is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.use_current_values(window, cx);
                            })),
                    ),
            )
            .child(div().text_sm().text_color(p.fg_muted).child(
                "Every tracker here uses these values, unless it has a custom exposure. Exposure must fit the tracker's frame rate.",
            ))
            .children(error.map(|error| ui::alert(AlertKind::Danger, p, error)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        small("exposure-save", "Save exposure", ButtonKind::Primary).on_click(
                            cx.listener(move |this, _, _, cx| this.save_exposure(group, cx)),
                        ),
                    )
                    .child(
                        small("exposure-cancel", "Cancel", ButtonKind::Ghost)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn opening_the_form_again_drops_the_last_error(cx: &mut TestAppContext) {
        crate::test_app::start(cx);
        let window = cx.add_window(ScreensView::new);
        window
            .update(cx, |view, window, cx| {
                view.current.error = Some("Couldn't read the tracker's exposure.".into());
                view.edit_exposure(ScreenGroupId::new(1), window, cx);
                assert_eq!(view.current.error, None);
            })
            .expect("test window open");
    }
}
