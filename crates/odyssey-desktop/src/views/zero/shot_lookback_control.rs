//! The shot lookback setting of the zero window, read from and written to the tracker through the
//! hub.

use gpui::component::input::Input;
use gpui::{Context, IntoElement, ParentElement as _, Styled as _, Window, div, px};

use super::ANSWER_TIMEOUT;
use super::device_controls::DeviceControls;
use super::device_state::MAX_SHOT_LOOKBACK_MS;
use crate::components::ui::{ButtonKind, button};
use crate::runtime;
use crate::theme::Palette;

fn clamp_shot_lookback(typed: i32) -> u16 {
    u16::try_from(typed.clamp(0, i32::from(MAX_SHOT_LOOKBACK_MS))).unwrap_or(MAX_SHOT_LOOKBACK_MS)
}

impl DeviceControls {
    pub(super) fn show_shot_lookback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let revision = self.state.shot_lookback_revision();
        if self.shown_revision == revision {
            return;
        }
        self.shown_revision = revision;
        let text = self.state.shot_lookback_ms().to_string();
        self.shot_lookback_input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub(super) fn shot_lookback_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.shot_lookback_input.read(cx).value();
        let Ok(number) = typed.parse::<i32>() else {
            return;
        };
        let lookback_ms = clamp_shot_lookback(number);
        self.state.set_shot_lookback_ms(lookback_ms);
        self.shown_revision = self.state.shot_lookback_revision();
        let shown = lookback_ms.to_string();
        if *typed != *shown {
            self.shot_lookback_input
                .update(cx, |input, cx| input.set_value(shown, window, cx));
        }
        cx.notify();
    }

    fn step_shot_lookback(&mut self, up: bool, cx: &mut Context<Self>) {
        let lookback_ms = self.state.shot_lookback_ms();
        if up && lookback_ms < MAX_SHOT_LOOKBACK_MS {
            self.state.set_shot_lookback_ms(lookback_ms + 1);
        } else if !up && lookback_ms > 0 {
            self.state.set_shot_lookback_ms(lookback_ms - 1);
        }
        cx.notify();
    }

    fn run_command<T: Send + 'static>(
        &mut self,
        command: impl Future<Output = Result<T, String>> + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.settings_pending = true;
        self.lookback_error = None;
        self.lookback_notice = Some("Updating shot lookback…");
        cx.notify();
        let disconnected = self.disconnected.clone();
        let done = runtime::spawn(async move {
            tokio::select! {
                () = disconnected.cancelled() => Err("The tracker disconnected. Reconnect it to continue.".to_owned()),
                result = tokio::time::timeout(ANSWER_TIMEOUT, command) => result.unwrap_or_else(|_| Err(format!("The tracker didn't answer within {} seconds. Make sure it's turned on and nearby, then select Reload shot lookback.", ANSWER_TIMEOUT.as_secs()))),
            }
        });
        let controls = cx.entity();
        cx.spawn(async move |_, cx| {
            let result = done.await.unwrap_or_else(|error| Err(error.to_string()));
            controls.update(cx, |controls, cx| {
                controls.settings_pending = false;
                controls.lookback_notice = None;
                match result {
                    Ok(value) => apply(controls, value, cx),
                    Err(error) => {
                        controls.lookback_loaded = false;
                        controls.lookback_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn load_shot_lookback(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(service) = self.service(cx) else {
            return;
        };
        let device = service.device(self.device.uuid);
        let revision = self.state.shot_lookback_revision();
        self.run_command(
            async move { Ok(device.shot_lookback().await) },
            move |controls, lookback_ms, _| {
                controls.lookback_loaded = true;
                if controls.state.shot_lookback_revision() == revision {
                    controls.state.set_shot_lookback_ms(lookback_ms);
                }
            },
            cx,
        );
    }

    fn set_shot_lookback(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(service) = self.service(cx) else {
            return;
        };
        let device = service.device(self.device.uuid);
        device.set_shot_lookback(self.state.shot_lookback_ms());
        self.shot_lookback_changed(
            "Shot lookback changed until you close Odyssey. To keep it, select Save lookback.",
            cx,
        );
    }

    fn reset_shot_lookback(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(service) = self.service(cx) else {
            return;
        };
        let lookback_ms = service.device(self.device.uuid).reset_shot_lookback();
        self.state.set_shot_lookback_ms(lookback_ms);
        self.shot_lookback_changed(
            "Default shot lookback restored. To keep it, select Save lookback.",
            cx,
        );
    }

    fn shot_lookback_changed(&mut self, notice: &'static str, cx: &mut Context<Self>) {
        self.lookback_loaded = true;
        self.lookback_error = None;
        self.lookback_notice = Some(notice);
        cx.notify();
    }

    fn set_and_save_shot_lookback(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(service) = self.service(cx) else {
            return;
        };
        let device = service.device(self.device.uuid);
        device.set_shot_lookback(self.state.shot_lookback_ms());
        self.run_command(
            async move {
                device.save_shot_lookback().await.map_err(|error| {
                    format!("Shot lookback changed, but Odyssey couldn't save it. Select Reload shot lookback, then select Save lookback again. ({error})")
                })
            },
            |controls, (), _| {
                controls.lookback_loaded = true;
                controls.lookback_notice = Some("Shot lookback saved.");
            },
            cx,
        );
    }

    pub(super) fn shot_lookback_row(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.busy() || !self.connected;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(p.fg_strong)
                    .child("Shot lookback (milliseconds)"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button("zero-lookback-down", "−", ButtonKind::Secondary, p)
                            .small()
                            .disabled(busy)
                            .on_click(cx.listener(|controls, _, _, cx| {
                                controls.step_shot_lookback(false, cx);
                            })),
                    )
                    .child(
                        div().w(px(96.)).child(
                            Input::new(&self.shot_lookback_input)
                                .disabled(busy)
                                .h(px(40.)),
                        ),
                    )
                    .child(
                        button("zero-lookback-up", "+", ButtonKind::Secondary, p)
                            .small()
                            .disabled(busy)
                            .on_click(cx.listener(|controls, _, _, cx| {
                                controls.step_shot_lookback(true, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(
                            "zero-lookback-set",
                            "Try this lookback",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(|controls, _, _, cx| controls.set_shot_lookback(cx))),
                    )
                    .child(
                        button(
                            "zero-lookback-reset",
                            "Restore default",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(
                            cx.listener(|controls, _, _, cx| controls.reset_shot_lookback(cx)),
                        ),
                    )
                    .child(
                        button(
                            "zero-lookback-save",
                            "Save lookback",
                            ButtonKind::Secondary,
                            p,
                        )
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(|controls, _, _, cx| {
                            controls.set_and_save_shot_lookback(cx);
                        })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_lookbacks_stick_to_the_range() {
        assert_eq!(clamp_shot_lookback(-5), 0);
        assert_eq!(clamp_shot_lookback(0), 0);
        assert_eq!(clamp_shot_lookback(250), 250);
        assert_eq!(clamp_shot_lookback(1023), 1023);
        assert_eq!(clamp_shot_lookback(1024), 1023);
        assert_eq!(clamp_shot_lookback(i32::MAX), 1023);
    }
}
