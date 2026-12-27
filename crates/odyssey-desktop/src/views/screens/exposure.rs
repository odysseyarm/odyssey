//! The form that sets the exposure and gain that trackers on a screen share.

use gpui::{Context, Div, FontWeight, ParentElement as _, Styled as _, Task, Window, div};
use odyssey_hub_client::client::DeviceClient;
use odyssey_hub_common::device::Device;
use odyssey_protocol::defaults::pag7665;
use odyssey_protocol::pag7665::Exposure;

use super::ScreensView;
use crate::components::sensor_settings::{exposure_rows, parse_exposure_gain, read_live_exposure};
use crate::components::ui::{self, AlertKind, ButtonKind, button};
use crate::runtime;
use crate::screen_groups::ScreenGroups;
use crate::theme::Palette;

/// What empty fields start from: the exposure in microseconds and the gain a tracker ships with.
const DEFAULTS: (u16, u8) = (
    Exposure::from_register(pag7665::EXPOSURE).micros(),
    pag7665::GAIN,
);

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

    /// A group without an exposure starts from what the tracker chosen in Setup uses.
    pub(super) fn edit_exposure(
        &mut self,
        group: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel(cx);
        let shown = self.groups.read(cx).group(group);
        let preset = shown.and_then(|group| group.preset.clone());
        self.editing_exposure = Some(group);
        if let Some(preset) = preset {
            self.fill_exposure(preset.exposure_us, preset.gain, window, cx);
        } else {
            let (exposure_us, gain) = DEFAULTS;
            self.fill_exposure(exposure_us.into(), gain.into(), window, cx);
            self.use_current_values(window, cx);
        }
    }

    /// Moves the typed exposure and gain `step` rungs along the brightness scale.
    fn step_brightness(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::views::calibrate::manual::brightness::{LADDER, nearest};
        let exposure = self.exposure.read(cx).value().trim().parse::<u16>();
        let gain = self.gain.read(cx).value().trim().parse::<u8>();
        let next = nearest(exposure.unwrap_or(DEFAULTS.0), gain.unwrap_or(DEFAULTS.1))
            .saturating_add_signed(step)
            .min(LADDER.len() - 1);
        let (exposure, gain) = LADDER[next];
        self.fill_exposure(exposure.into(), gain.into(), window, cx);
        self.clear_exposure_error(cx);
    }

    fn clear_exposure_error(&mut self, cx: &mut Context<Self>) {
        self.current.error = None;
        self.groups.update(cx, ScreenGroups::clear_error);
    }

    fn fill_exposure(
        &self,
        exposure_us: u32,
        gain: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.exposure.update(cx, |input, cx| {
            input.set_value(exposure_us.to_string(), window, cx);
        });
        self.gain.update(cx, |input, cx| {
            input.set_value(gain.to_string(), window, cx);
        });
    }

    /// Fills the fields with what the camera uses right now, such as what auto exposure settled on.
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
                    let (exposure_us, gain) = (live.exposure.micros(), live.gain.get());
                    this.fill_exposure(exposure_us.into(), gain.into(), window, cx);
                } else {
                    tracing::warn!("Could not read the exposure in use");
                    this.current.error =
                        Some("Couldn't read the tracker's exposure. Try again.".into());
                }
                cx.notify();
            });
        }));
    }

    fn save_exposure(&mut self, group: u32, cx: &mut Context<Self>) {
        let (exposure, gain) = (
            self.exposure.read(cx).value().to_string(),
            self.gain.read(cx).value().to_string(),
        );
        let Ok(typed) = parse_exposure_gain(&exposure, &gain) else {
            self.save_tried = true;
            cx.notify();
            return;
        };
        self.checking = Some(group);
        self.clear_exposure_error(cx);
        self.groups.update(cx, |groups, cx| {
            groups.set_exposure(group, typed.into(), cx);
        });
    }

    pub(super) fn exposure_form(&self, group: u32, p: &Palette, cx: &Context<Self>) -> Div {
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
            .child(exposure_rows(
                &self.exposure,
                &self.gain,
                self.save_tried,
                false,
                p,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        small("exposure-dimmer", "Dimmer", ButtonKind::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.step_brightness(-1, window, cx)),
                        ),
                    )
                    .child(
                        small("exposure-brighter", "Brighter", ButtonKind::Secondary).on_click(
                            cx.listener(|this, _, window, cx| this.step_brightness(1, window, cx)),
                        ),
                    )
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

#[cfg(all(test, feature = "ui-automation"))]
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
                view.edit_exposure(1, window, cx);
                assert_eq!(view.current.error, None);
            })
            .expect("test window open");
    }
}
