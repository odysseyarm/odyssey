//! The tuning widgets for the PAG sensor.

use gpui::component::input::InputState;
use gpui::{
    AnyElement, App, Context, Entity, IntoElement, ParentElement as _, Styled as _, Subscription,
    Window, div,
};

use super::exposure_rows::{exposure_hint, gain_hint};
use super::field_issue::visible_issue;
use super::number_field::{bind_text, number_row, push_text};
use super::pag_state::{
    PAG_AREA_MAX, PAG_AREA_MIN, PAG_EXPOSURE, PAG_FPS, PAG_GAIN, PAG_LIGHT, PagState, pag_validate,
};
use super::settings_panel::SensorSettings;
use crate::theme::Palette;

/// The widgets of the PAG sensor.
pub(super) struct PagPanel {
    fps: Entity<InputState>,
    exposure: Entity<InputState>,
    gain: Entity<InputState>,
    light: Entity<InputState>,
    area_min: Entity<InputState>,
    area_max: Entity<InputState>,
}

impl PagPanel {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<SensorSettings>,
        subscriptions: &mut Vec<Subscription>,
    ) -> Self {
        Self {
            fps: bind_text(window, cx, subscriptions, |f| &mut f.pag.fps),
            exposure: bind_text(window, cx, subscriptions, |f| &mut f.pag.exposure_us),
            gain: bind_text(window, cx, subscriptions, |f| &mut f.pag.gain),
            light: bind_text(window, cx, subscriptions, |f| &mut f.pag.light_threshold),
            area_min: bind_text(window, cx, subscriptions, |f| &mut f.pag.area_lower),
            area_max: bind_text(window, cx, subscriptions, |f| &mut f.pag.area_upper),
        }
    }

    /// Shows `state` in the widgets.
    pub(super) fn push(&self, state: &PagState, window: &mut Window, cx: &mut App) {
        push_text(&self.fps, &state.fps, window, cx);
        push_text(&self.exposure, &state.exposure_us, window, cx);
        push_text(&self.gain, &state.gain, window, cx);
        push_text(&self.light, &state.light_threshold, window, cx);
        push_text(&self.area_min, &state.area_lower, window, cx);
        push_text(&self.area_max, &state.area_upper, window, cx);
    }

    /// `exposure_choice` goes above the exposure and gain. Those show only with the `own_exposure`
    /// buttons for them. `advanced` wraps the thresholds, and is told whether one is wrong.
    pub(super) fn render(
        &self,
        state: &PagState,
        show_issues: bool,
        exposure_choice: impl IntoElement,
        own_exposure: Option<impl IntoElement>,
        advanced: impl FnOnce(bool, Vec<AnyElement>) -> AnyElement,
        palette: &Palette,
    ) -> impl IntoElement {
        let issues = pag_validate(state).err().unwrap_or_default();
        let issue = |field: &str| visible_issue(&issues, field, show_issues);
        let own_exposure = own_exposure.map(|tools| {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(number_row(
                    PAG_EXPOSURE,
                    &self.exposure,
                    Some(format!(
                        "microseconds ({})",
                        exposure_hint(&state.exposure_us)
                    )),
                    issue(PAG_EXPOSURE),
                    palette,
                ))
                .child(number_row(
                    PAG_GAIN,
                    &self.gain,
                    Some(gain_hint(&state.gain)),
                    issue(PAG_GAIN),
                    palette,
                ))
                .child(tools)
        });
        let thresholds = [
            (PAG_LIGHT, &self.light, None),
            (PAG_AREA_MIN, &self.area_min, Some("pixels")),
            (PAG_AREA_MAX, &self.area_max, Some("pixels")),
        ];
        let threshold_issue = thresholds.iter().any(|(field, ..)| issue(field).is_some());
        let thresholds = thresholds
            .into_iter()
            .map(|(field, input, hint)| {
                number_row(field, input, hint.map(str::to_owned), issue(field), palette)
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.fg_strong)
                    .child("Camera"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(number_row(
                        PAG_FPS,
                        &self.fps,
                        Some("frames per second".into()),
                        issue(PAG_FPS),
                        palette,
                    ))
                    .child(exposure_choice)
                    .children(own_exposure)
                    .child(advanced(threshold_issue, thresholds)),
            )
    }
}
